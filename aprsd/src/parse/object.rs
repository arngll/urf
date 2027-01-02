// SPDX-License-Identifier: ISC

//! APRS object and item parsing.
//!
//! Object format: `;name_____*DDHHMMzddmm.mmN/dddmm.mmE...`, with `_` in
//! place of the `*` if the object is killed.
//!
//! Item format: `)name!ddmm.mmN/dddmm.mmE...`, with `_` in place of the `!`
//! if the item is killed.

use crate::error::Error;
use crate::parse::position::{parse_compressed_position, parse_uncompressed_position};
use crate::types::{ObjState, Object, ObjectName, Payload};
use aprsd_client::Symbol;
use urf::geo::Position;

const SHORTEST_ITEM_NAME: usize = 3;

fn named(field: &[u8]) -> Result<ObjectName, Error> {
    ObjectName::parse(String::from_utf8_lossy(field).trim_end_matches(' '))
        .map_err(|_| Error::InvalidObject("name"))
}

fn parse_place(data: &[u8]) -> Result<(Position, Symbol, &[u8]), Error> {
    if data.first().is_some_and(u8::is_ascii_digit) {
        return parse_uncompressed_position(data);
    }
    let (located, rest) = parse_compressed_position(data)?;
    Ok((located.pos, located.symbol, rest))
}

/// Parse an object report (after the `;` data type byte).
///
/// The object name is 9 characters, padded with spaces, and is followed by
/// `*` (live) or `_` (killed), then an optional timestamp and the position
/// data.
pub fn parse_object(data: &[u8]) -> Result<Payload, Error> {
    if data.len() < 10 {
        return Err(Error::TooShort("object"));
    }

    let name = named(&data[..9])?;
    let state = match data[9] {
        b'*' => ObjState::Live,
        b'_' => ObjState::Killed,
        _ => return Err(Error::InvalidObject("invalid state char")),
    };

    let pos_data = match &data[10..] {
        [d0, d1, d2, d3, d4, d5, b'z' | b'/' | b'h', after @ ..]
            if [d0, d1, d2, d3, d4, d5].iter().all(|d| d.is_ascii_digit()) =>
        {
            after
        }
        untimed => untimed,
    };
    let (pos, symbol, rest) = parse_place(pos_data)?;

    let comment = String::from_utf8_lossy(rest).to_string();

    Ok(Payload::Object(Object { name, state, pos, symbol, comment }))
}

/// Parse an item report (after the `)` data type byte).
///
/// The item name is 3–9 characters, terminated by `!` (live) or `_` (killed).
pub fn parse_item(data: &[u8]) -> Result<Payload, Error> {
    // Find the state delimiter (! or _), which follows at most 9 characters
    let mut name_end = None;
    let mut state = ObjState::Live;
    for (i, &byte) in data.iter().enumerate().take(10) {
        match byte {
            b'!' => {
                name_end = Some(i);
                state = ObjState::Live;
                break;
            }
            b'_' => {
                name_end = Some(i);
                state = ObjState::Killed;
                break;
            }
            _ => {}
        }
    }

    let name_end = name_end.ok_or(Error::InvalidObject("no item state delimiter"))?;
    if name_end < SHORTEST_ITEM_NAME {
        return Err(Error::InvalidObject("item name under 3 characters"));
    }

    let name = named(&data[..name_end])?;
    let pos_data = &data[name_end + 1..];
    let (pos, symbol, rest) = parse_place(pos_data)?;

    let comment = String::from_utf8_lossy(rest).to_string();

    Ok(Payload::Item(Object { name, state, pos, symbol, comment }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Object, ObjectName};

    #[test]
    fn test_parse_object_live() {
        let data = b"TestObj  *4903.50N/07201.75W-Test comment";
        let result = parse_object(data).unwrap();
        match result {
            Payload::Object(Object { name, state, pos, comment, .. }) => {
                assert_eq!(name.as_str(), "TestObj");
                assert_eq!(state, ObjState::Live);
                assert!((pos.lat - 49.05833).abs() < 0.001);
                assert_eq!(comment, "Test comment");
            }
            _ => panic!("Expected Object"),
        }
    }

    #[test]
    fn an_object_report_with_its_timestamp_is_parsed() {
        assert_eq!(
            parse_object(b"LEMFEST  *150800z4736.00N/12218.00WEHamfest").ok(),
            Some(Payload::Object(Object {
                name: ObjectName::parse("LEMFEST").unwrap(),
                state: ObjState::Live,
                pos: Position::new(47.6, -122.3),
                symbol: Symbol::try_from(*b"/E").unwrap(),
                comment: "Hamfest".into(),
            }))
        );
        for stamp in ["092345/", "234517h"] {
            let report = format!("LEADER   _{stamp}4903.50N/07201.75W>088/036");
            assert!(
                matches!(
                    parse_object(report.as_bytes()),
                    Ok(Payload::Object(Object { state: ObjState::Killed, .. }))
                ),
                "{report}"
            );
        }
    }

    #[test]
    fn the_comment_of_an_object_or_item_is_the_octets_that_were_sent() {
        let object = parse_object(b"TestObj  *4903.50N/07201.75W-caf\xE9 ").unwrap();
        let item = parse_item(b"Aid#5!4903.50N/07201.75W-caf\xE9 ").unwrap();
        for payload in [object, item] {
            let (Payload::Object(Object { comment, .. }) | Payload::Item(Object { comment, .. })) =
                payload
            else {
                panic!("expected an object or an item")
            };
            assert_eq!(comment, b"caf\xE9 ");
        }
    }

    #[test]
    fn the_spaces_before_an_object_name_are_part_of_it() {
        assert_eq!(
            parse_object(b" NET 75  *150800z4736.00N/12218.00WENet").ok(),
            Some(Payload::Object(Object {
                name: ObjectName::parse(" NET 75").unwrap(),
                state: ObjState::Live,
                pos: Position::new(47.6, -122.3),
                symbol: Symbol::try_from(*b"/E").unwrap(),
                comment: "Net".into(),
            }))
        );
    }

    #[test]
    fn test_parse_object_killed() {
        let data = b"TestObj  _4903.50N/07201.75W-Gone";
        let result = parse_object(data).unwrap();
        match result {
            Payload::Object(Object { state, .. }) => {
                assert_eq!(state, ObjState::Killed);
            }
            _ => panic!("Expected Object"),
        }
    }

    #[test]
    fn test_parse_item_live() {
        let data = b"Aid#5!4903.50N/07201.75W-Aid station";
        let result = parse_item(data).unwrap();
        match result {
            Payload::Item(Object { name, state, comment, .. }) => {
                assert_eq!(name.as_str(), "Aid#5");
                assert_eq!(state, ObjState::Live);
                assert_eq!(comment, "Aid station");
            }
            _ => panic!("Expected Item"),
        }
    }

    #[test]
    fn test_parse_item_killed() {
        let data = b"Aid#5_4903.50N/07201.75W-";
        let result = parse_item(data).unwrap();
        match result {
            Payload::Item(Object { state, .. }) => {
                assert_eq!(state, ObjState::Killed);
            }
            _ => panic!("Expected Item"),
        }
    }

    #[test]
    fn an_object_or_item_with_a_compressed_position_is_parsed() {
        let object = Object {
            name: ObjectName::parse("LEADER").unwrap(),
            state: ObjState::Live,
            pos: Position::new(49.5, -72.75),
            symbol: Symbol::try_from(*b"/>").unwrap(),
            comment: "hello".into(),
        };
        let read = |payload: Result<Payload, Error>| match payload {
            Ok(Payload::Object(object) | Payload::Item(object)) => {
                let hundredths = |degrees: f64| (degrees * 100.0).round() / 100.0;
                let pos = Position::new(hundredths(object.pos.lat), hundredths(object.pos.lon));
                Some(Object { pos, ..object })
            }
            _ => None,
        };
        let timed = parse_object(b"LEADER   *092345z/5L!!<*e7>7P[hello");
        assert_eq!(read(timed), Some(object.clone()));
        assert_eq!(read(parse_item(b"LEADER!/5L!!<*e7>7P[hello")), Some(object));
    }

    #[test]
    fn an_item_name_is_at_least_three_characters() {
        assert_eq!(
            parse_item(b"AB!4903.50N/07201.75W-").unwrap_err().to_string(),
            Error::InvalidObject("item name under 3 characters").to_string()
        );
        assert!(parse_item(b"ABC!4903.50N/07201.75W-").is_ok());
    }

    #[test]
    fn test_parse_object_too_short() {
        assert!(parse_object(b"short").is_err());
    }

    #[test]
    fn test_parse_item_too_short() {
        assert!(parse_item(b"x!y").is_err());
    }
}

#[cfg(test)]
mod properties;
