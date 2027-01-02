// SPDX-License-Identifier: ISC

//! Decoding of uncompressed and compressed APRS positions, and encoding of
//! uncompressed ones.

use crate::error::Error;
use crate::types::{Extension, Located, Phg};
use aprsd_client::{Course, CourseSpeed, Symbol};
use bstr::BString;
use urf::geo::{Ambiguity, Position};

const NMEA_SOURCE: u8 = 0b0001_1000;
const GGA: u8 = 0b0001_0000;

pub fn encode_uncompressed(pos: &Position, symbol: Symbol) -> String {
    let ns = if pos.lat >= 0.0 { 'N' } else { 'S' };
    let ew = if pos.lon >= 0.0 { 'E' } else { 'W' };
    format!(
        "{}{}{}{}{}{}",
        degrees_and_minutes(pos.lat, 2),
        ns,
        symbol.table() as char,
        degrees_and_minutes(pos.lon, 3),
        ew,
        symbol.code() as char,
    )
}

fn degrees_and_minutes(coordinate: f64, degree_digits: usize) -> String {
    let hundredths = (coordinate.abs() * 60.0 * 100.0).round() as u32;
    let degrees = hundredths / 6000;
    let minutes = f64::from(hundredths % 6000) / 100.0;
    format!("{degrees:0degree_digits$}{minutes:05.2}")
}

/// Parse a standard uncompressed position: `ddmm.mmN/dddmm.mmEk`.
///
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

    let pos = parse_lat_lon(lat_str, lon_str)?;

    Ok((pos, Symbol::try_from([sym_table, sym_code])?, rest))
}

fn parse_lat_lon(lat_str: &[u8], lon_str: &[u8]) -> Result<Position, Error> {
    let (lat, lat_amb) = parse_lat(lat_str)?;
    let (lon, _) = parse_lon(lon_str)?;
    Ok(Position { lat, lon, ambiguity: lat_amb })
}

fn digit_run(s: &[u8]) -> Result<u32, Error> {
    super::digits(s).ok_or(Error::InvalidPosition("non-digit"))
}

/// Parse latitude string: `ddmm.mmN` (8 bytes).
/// Spaces indicate ambiguity. Returns (decimal_degrees, ambiguity_level).
fn parse_lat(s: &[u8]) -> Result<(f64, Ambiguity), Error> {
    if s.len() != 8 {
        return Err(Error::InvalidPosition("lat length"));
    }
    parse_coordinate(s, 2, *b"NS")
}

/// Parse a longitude string: `dddmm.mmE` (9 bytes).
///
/// Spaces in place of digits indicate ambiguity.  Returns
/// (decimal_degrees, ambiguity_level).
fn parse_lon(s: &[u8]) -> Result<(f64, Ambiguity), Error> {
    if s.len() != 9 {
        return Err(Error::InvalidPosition("lon length"));
    }
    parse_coordinate(s, 3, *b"EW")
}

fn parse_coordinate(
    s: &[u8],
    degree_digits: usize,
    hemispheres: [u8; 2],
) -> Result<(f64, Ambiguity), Error> {
    let hemisphere = s[s.len() - 1];
    if !hemispheres.contains(&hemisphere) {
        return Err(Error::InvalidPosition("hemisphere"));
    }
    let mut digits = s[..s.len() - 1].to_vec();
    let dot = degree_digits + 2;
    let spaces =
        [dot + 2, dot + 1, dot - 1, dot - 2].into_iter().take_while(|&at| digits[at] == b' ');
    let ambiguity = Ambiguity::try_from(spaces.count() as u32)
        .map_err(|_| Error::InvalidPosition("ambiguity"))?;
    for b in &mut digits {
        if *b == b' ' {
            *b = b'0';
        }
    }
    if digits[dot] != b'.' {
        return Err(Error::InvalidPosition("decimal point"));
    }
    let degrees = f64::from(digit_run(&digits[..degree_digits])?);
    let minutes = f64::from(digit_run(&digits[degree_digits..dot])?)
        + f64::from(digit_run(&digits[dot + 1..dot + 3])?) / 100.0;
    let value = degrees + minutes / 60.0;
    Ok((if hemisphere == hemispheres[1] { -value } else { value }, ambiguity))
}

/// Parse a compressed position: the 13 bytes after the data type character.
///
/// Format: sym_table(1) + YYYY(4) + XXXX(4) + sym_code(1) + cs(1) + se(1) + type(1)
///
/// Returns the position and the bytes that follow it, which are the comment.
pub fn parse_compressed_position(data: &[u8]) -> Result<(Located, &[u8]), Error> {
    if data.len() < 13 {
        return Err(Error::TooShort("compressed position"));
    }

    let sym_table = compressed_table(data[0]);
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

    let lat_val = f64::from(y1) * 91.0 * 91.0 * 91.0
        + f64::from(y2) * 91.0 * 91.0
        + f64::from(y3) * 91.0
        + f64::from(y4);
    let lon_val = f64::from(x1) * 91.0 * 91.0 * 91.0
        + f64::from(x2) * 91.0 * 91.0
        + f64::from(x3) * 91.0
        + f64::from(x4);

    let lat = 90.0 - lat_val / 380926.0;
    let lon = -180.0 + lon_val / 190463.0;

    let nmea_source = t_byte.wrapping_sub(33) & NMEA_SOURCE;

    let mut course_speed = None;
    let mut altitude = None;

    if cs_byte != b' ' && se_byte != b' ' {
        let c = f64::from(cs_byte.wrapping_sub(33));
        let s = f64::from(se_byte.wrapping_sub(33));

        if nmea_source == GGA {
            // Altitude: cs_byte and se_byte encode base-91 altitude
            let alt_val = c * 91.0 + s;
            altitude = Some(1.002_f64.powf(alt_val));
        } else {
            // Course/speed
            course_speed = compressed_course_speed(c, s);
        }
    }

    Ok((
        Located {
            pos: Position::new(lat, lon),
            symbol: Symbol::try_from([sym_table, sym_code])?,
            course_speed,
            extension: altitude.map(Extension::Altitude),
            comment: BString::default(),
            messaging: false,
        },
        rest,
    ))
}

fn compressed_table(table: u8) -> u8 {
    match table {
        overlay @ b'a'..=b'j' => overlay - b'a' + b'0',
        table => table,
    }
}

fn compressed_course_speed(c: f64, s: f64) -> Option<CourseSpeed> {
    if !(0.0..=89.0).contains(&c) {
        return None;
    }
    Some(CourseSpeed { course: Course::bearing((c * 4.0) as u16), speed: 1.08_f64.powf(s) - 1.0 })
}

fn base91_val(b: u8) -> Result<u32, Error> {
    if !(33..=124).contains(&b) {
        return Err(Error::InvalidPosition("base91 out of range"));
    }
    Ok(u32::from(b - 33))
}

/// Parse a course/speed extension: `ccc/sss` (7 bytes).
pub fn parse_course_speed(data: &[u8]) -> Option<(CourseSpeed, &[u8])> {
    if data.len() < 7 {
        return None;
    }
    if data[3] != b'/' {
        return None;
    }
    let course = Course::try_from(u32::from(parse_3digit(&data[..3])?)).ok()?;
    let speed = parse_3digit(&data[4..7])?;
    Some((CourseSpeed { course, speed: f64::from(speed) }, &data[7..]))
}

fn parse_3digit(s: &[u8]) -> Option<u16> {
    if s.len() != 3 {
        return None;
    }
    u16::try_from(super::digits(s)?).ok()
}

/// Parse a PHG extension: `PHGphgd` (7 bytes).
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
    let gain = g;
    // Directivity: 0=omni, 1=45°NE, 2=90°E, etc.
    let directivity = if d == 0 { 0 } else { u16::from(d) * 45 };

    Some((Phg { power, height, gain, directivity }, &data[7..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aprsd_client::{Course, Fault};
    use urf::geo::Ambiguity;

    #[test]
    fn test_parse_standard_position() {
        // 49°05.00'N, 72°04.50'W
        let data = b"4905.00N/07204.50Wk";
        let (pos, sym, rest) = parse_uncompressed_position(data).unwrap();
        assert!((pos.lat - 49.08333).abs() < 0.001);
        assert!((pos.lon - (-72.075)).abs() < 0.001);
        assert_eq!(pos.ambiguity, Ambiguity::NONE);
        assert_eq!(sym.table(), b'/');
        assert_eq!(sym.code(), b'k');
        assert!(rest.is_empty());
    }

    #[test]
    fn test_parse_position_with_comment() {
        let data = b"4903.50N/07201.75W-Hello";
        let (pos, sym, rest) = parse_uncompressed_position(data).unwrap();
        assert!((pos.lat - 49.05833).abs() < 0.001);
        assert!((pos.lon - (-72.02917)).abs() < 0.001);
        assert_eq!(sym.code(), b'-');
        assert_eq!(rest, b"Hello");
    }

    #[test]
    fn test_parse_position_south_east() {
        let data = b"3400.00S\\15100.00Ek";
        let (pos, sym, _) = parse_uncompressed_position(data).unwrap();
        assert!(pos.lat < 0.0);
        assert!(pos.lon > 0.0);
        assert_eq!(sym.table(), b'\\');
    }

    #[test]
    fn test_parse_position_with_ambiguity() {
        // A space replaces the last digit of the latitude minutes
        let data = b"4903.5 N/07201.75W-";
        let (pos, _, _) = parse_uncompressed_position(data).unwrap();
        assert_eq!(pos.ambiguity.digits(), 1);
    }

    #[test]
    fn test_parse_compressed_position() {
        // Example from APRS spec
        let data = b"/5L!!<*e7>7P[";
        let (located, rest) = parse_compressed_position(data).unwrap();
        assert!((located.pos.lat - 49.5).abs() < 0.1);
        assert!((located.pos.lon - (-72.75)).abs() < 0.1);
        assert_eq!(located.symbol.table(), b'/');
        assert!(rest.is_empty());
    }

    #[test]
    fn a_compressed_course_of_0_is_north_as_linbpq_and_direwolf_read_it() {
        let degrees = |c: u8| {
            let mut data = *b"/5L!!<*e7>7P[";
            data[10] = c;
            parse_compressed_position(&data).unwrap().0.course_speed.map(|cs| cs.course.degrees())
        };
        assert_eq!(b"!\"7z{".map(degrees), [Some(360), Some(4), Some(88), Some(356), None]);
    }

    #[test]
    fn a_compressed_position_from_a_gga_sentence_carries_its_altitude() {
        let (located, _) = parse_compressed_position(b"/5L!!<*e7OS]S").unwrap();
        assert_eq!(located.course_speed, None);
        let Some(Extension::Altitude(feet)) = located.extension else {
            panic!("no altitude");
        };
        assert_eq!(feet.trunc(), 10004.0);
    }

    #[test]
    fn a_compressed_position_from_an_rmc_sentence_carries_its_course_and_speed() {
        let (located, _) = parse_compressed_position(b"/5L!!<*e7>7P^").unwrap();
        assert_eq!(located.extension, None);
        let moving = located.course_speed.unwrap();
        assert_eq!((moving.course.degrees(), (moving.speed * 10.0).round()), (88, 362.0));
    }

    #[test]
    fn test_course_speed_parse() {
        let data = b"088/036extra";
        let (cs, rest) = parse_course_speed(data).unwrap();
        assert_eq!(cs.course.degrees(), 88);
        assert_eq!(cs.speed, 36.0);
        assert_eq!(rest, b"extra");
    }

    #[test]
    fn a_course_of_000_is_unknown_and_one_over_360_is_no_course() {
        let (cs, _) = parse_course_speed(b"000/000").unwrap();
        assert_eq!(cs.course, Course::UNKNOWN);
        let (cs, _) = parse_course_speed(b"360/010").unwrap();
        assert_eq!(cs.course, Course::NORTH);
        assert!(parse_course_speed(b"361/010").is_none());
    }

    #[test]
    fn a_position_whose_symbol_is_not_one_does_not_parse() {
        assert_eq!(
            parse_uncompressed_position(b"4905.00Na07204.50Wk").unwrap_err().to_string(),
            Fault::SymbolTable(97).to_string()
        );
        assert_eq!(
            parse_uncompressed_position(b"4905.00N/07204.50W ").unwrap_err().to_string(),
            Fault::SymbolCode(32).to_string()
        );
        assert_eq!(
            parse_compressed_position(b"/5L!!<*e7 7P[").unwrap_err().to_string(),
            Fault::SymbolCode(32).to_string()
        );
    }

    #[test]
    fn a_compressed_overlay_a_to_j_is_the_overlay_0_to_9() {
        let (located, _) = parse_compressed_position(b"a5L!!<*e7>7P[").unwrap();
        assert_eq!(located.symbol, Symbol::try_from(*b"0>").unwrap());
        let (located, _) = parse_compressed_position(b"j5L!!<*e7>7P[").unwrap();
        assert_eq!(located.symbol, Symbol::try_from(*b"9>").unwrap());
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

    #[test]
    fn encoding_a_position_is_the_inverse_of_parsing_it() {
        let pos = Position::new(49.08333, -72.075);
        let encoded = encode_uncompressed(&pos, Symbol::try_from(*b"/k").unwrap());
        assert_eq!(encoded, "4905.00N/07204.50Wk");
        let (parsed, symbol, rest) = parse_uncompressed_position(encoded.as_bytes()).unwrap();
        assert!((parsed.lat - pos.lat).abs() < 0.0001);
        assert!((parsed.lon - pos.lon).abs() < 0.0001);
        assert_eq!(symbol, Symbol::try_from(*b"/k").unwrap());
        assert_eq!(rest, b"");
        assert_eq!(
            encode_uncompressed(&Position::new(-33.86, 151.21), Symbol::try_from(*b"\\-").unwrap()),
            "3351.60S\\15112.60E-"
        );
    }

    #[test]
    fn minutes_that_round_to_60_are_the_next_degree() {
        assert_eq!(
            encode_uncompressed(
                &Position::new(41.99999, -71.99999),
                Symbol::try_from(*b"/k").unwrap()
            ),
            "4200.00N/07200.00Wk"
        );
    }
}

#[cfg(test)]
mod properties;
