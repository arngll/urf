// SPDX-License-Identifier: ISC

use super::*;
use proptest::prelude::*;

use crate::{beacon::format_position_beacon, config::AprsBeacon, strategy};

fn base91(mut value: u32) -> [u8; 4] {
    let mut digits = [0; 4];
    for byte in digits.iter_mut().rev() {
        *byte = 33 + (value % 91) as u8;
        value /= 91;
    }
    digits
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn a_position_is_within_half_a_hundredth_of_a_minute(
        pos in strategy::position(), symbol in strategy::symbol(), tail in any::<Vec<u8>>(),
    ) {
        let mut wire = encode_uncompressed(&pos, symbol).into_bytes();
        wire.extend_from_slice(&tail);
        let (read, icon, rest) = parse_uncompressed_position(&wire).unwrap();
        prop_assert_eq!((icon, rest), (symbol, tail.as_slice()));
        prop_assert!((read.lat - pos.lat).abs() <= 0.5 / 6000.0 + 1e-12);
        prop_assert!((read.lon - pos.lon).abs() <= 0.5 / 6000.0 + 1e-12);
    }

    #[test]
    fn any_position_is_read_or_refused(data in any::<Vec<u8>>(), other in any::<Vec<u8>>()) {
        let _ = parse_uncompressed_position(&data);
        let _ = parse_compressed_position(&data);
        let _ = parse_lat_lon(&data, &other);
        let _ = parse_lat(&data);
        let _ = parse_lon(&other);
    }

    #[test]
    fn omitted_minute_digits_give_the_ambiguity(
        lat in 0..=90u8, lon in 0..=180u16, digits in 0..=4usize, south in any::<bool>(), west in any::<bool>(),
    ) {
        let minutes = ["00.00", "00.0 ", "00.  ", "0 .  ", "  .  "][digits];
        let ns = if south { 'S' } else { 'N' };
        let ew = if west { 'W' } else { 'E' };
        let latitude = format!("{lat:02}{minutes}{ns}");
        let longitude = format!("{lon:03}{minutes}{ew}");
        let pos = parse_lat_lon(latitude.as_bytes(), longitude.as_bytes()).unwrap();
        prop_assert_eq!(pos.ambiguity.digits() as usize, digits);
        prop_assert_eq!(pos.lat, f64::from(lat) * if south { -1.0 } else { 1.0 });
        prop_assert_eq!(pos.lon, f64::from(lon) * if west { -1.0 } else { 1.0 });
    }

    #[test]
    fn compressed_coordinates_and_overlays_are_read(
        y in 0..91u32.pow(4), x in 0..91u32.pow(4), symbol in strategy::symbol(),
        suffix in any::<[u8; 3]>(), tail in any::<Vec<u8>>(),
    ) {
        let table = match symbol.table() {
            digit @ b'0'..=b'9' => digit - b'0' + b'a',
            other => other,
        };
        let mut wire = vec![table];
        wire.extend(base91(y));
        wire.extend(base91(x));
        wire.push(symbol.code());
        wire.extend(suffix);
        wire.extend_from_slice(&tail);
        let (located, rest) = parse_compressed_position(&wire).unwrap();
        prop_assert_eq!(located.symbol, symbol);
        prop_assert_eq!(located.pos, Position::new(90.0 - f64::from(y) / 380926.0, f64::from(x) / 190463.0 - 180.0));
        prop_assert_eq!(rest, tail.as_slice());
    }

    #[test]
    fn any_extension_is_read_or_refused(bytes in any::<Vec<u8>>()) {
        let _ = parse_3digit(&bytes);
        let _ = parse_course_speed(&bytes);
        let _ = parse_phg(&bytes);
    }

    #[test]
    fn course_and_speed_come_back(course in 0u32..=360, speed in 0u16..=999) {
        let motion = CourseSpeed { course: Course::try_from(course).unwrap(), speed: f64::from(speed) };
        let beacon = format_position_beacon(&AprsBeacon::default(), &Position::new(0.0, 0.0), Some(&motion));
        prop_assert_eq!(parse_course_speed(&beacon.as_bytes()[20..]), Some((motion, &b""[..])));
        prop_assert_eq!(parse_3digit(format!("{speed:03}").as_bytes()), Some(speed));
    }

    #[test]
    fn phg_digits_give_power_height_gain_and_direction(
        [p,h,g,d] in prop::array::uniform4(0u8..=9),
    ) {
        let beacon = AprsBeacon { phg: format!("{p}{h}{g}{d}"), ..AprsBeacon::default() };
        let wire = format_position_beacon(&beacon, &Position::new(0.0, 0.0), None);
        let expected = Phg { power: p.pow(2), height: 10 * 2u16.pow(h.into()), gain: g, directivity: 45 * u16::from(d) };
        prop_assert_eq!(parse_phg(&wire.as_bytes()[20..]), Some((expected, &b""[..])));
    }
}
