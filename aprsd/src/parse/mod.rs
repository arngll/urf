// SPDX-License-Identifier: ISC

//! APRS payload parsing.
//!
//! The main entry point is [`parse_aprs_payload`] which dispatches on the
//! first byte of the information field to the appropriate sub-parser.

pub mod message;
pub mod mice;
pub mod object;
pub mod position;
pub mod weather;

use crate::error::Error;
use crate::types::{Extension, Located, Payload};
use aprsd_client::Tnc2;
use position::{
    parse_compressed_position, parse_course_speed, parse_phg, parse_uncompressed_position,
};

/// Parse an APRS information field into a structured payload.
///
/// `dst` is the raw destination callsign (6 chars, for MIC-E decoding).
/// `info` is the information field bytes (after the PID byte in AX.25).
pub fn parse_aprs_payload(dst: &[u8], info: &[u8]) -> Result<Payload, Error> {
    match info.strip_prefix(b"}") {
        Some(line) => parse_third_party(line),
        None => parse_own(dst, info),
    }
}

fn parse_own(dst: &[u8], info: &[u8]) -> Result<Payload, Error> {
    if info.is_empty() {
        return Err(Error::TooShort("empty info field"));
    }

    let data_type = info[0];
    let payload = &info[1..];

    match data_type {
        // Position without timestamp (no messaging)
        b'!' => parse_position_report(payload, false),
        // Position without timestamp (with messaging)
        b'=' => parse_position_report(payload, true),
        // Position with timestamp (no messaging)
        b'/' => {
            // Skip 7-byte timestamp (DHM or HMS)
            if payload.len() < 7 {
                return Err(Error::TooShort("timestamp"));
            }
            parse_position_report(&payload[7..], false)
        }
        // Position with timestamp (with messaging)
        b'@' => {
            if payload.len() < 7 {
                return Err(Error::TooShort("timestamp"));
            }
            parse_position_report(&payload[7..], true)
        }
        // MIC-E (current and old data)
        b'`' | b'\x1c' | b'\'' | b'\x1d' => {
            let mice::MicEResult { pos, symbol, course_speed, status, altitude } =
                mice::decode_mic_e_full(dst, payload)?;
            Ok(Payload::Position(Located {
                pos,
                symbol,
                course_speed: Some(course_speed),
                extension: altitude.map(Extension::Altitude),
                comment: status,
                messaging: false,
            }))
        }
        // Object
        b';' => object::parse_object(payload),
        // Item
        b')' => object::parse_item(payload),
        // Message
        b':' => message::parse_message(payload),
        // Positionless weather
        b'_' => {
            let rest = weather::parse_weather_timestamp(payload)?;
            let report = weather::parse_weather_fields(rest)?;
            Ok(Payload::Weather { pos: None, symbol: None, report })
        }
        // Status
        b'>' => {
            let text = String::from_utf8_lossy(payload).to_string();
            Ok(Payload::Status { text })
        }
        // Telemetry
        b'T' => Ok(parse_telemetry(payload)),
        // Query
        b'?' => {
            let query_type = String::from_utf8_lossy(payload).trim().to_string();
            Ok(Payload::Query { query_type })
        }
        // User-defined
        b'{' | b'<' => {
            let raw = String::from_utf8_lossy(payload).to_string();
            Ok(Payload::UserDefined { raw })
        }
        _ => {
            // Unrecognized data type: keep the whole field
            let raw = String::from_utf8_lossy(info).to_string();
            Ok(Payload::UserDefined { raw })
        }
    }
}

/// Parse a position report, either compressed or uncompressed.
fn parse_position_report(data: &[u8], messaging: bool) -> Result<Payload, Error> {
    if data.is_empty() {
        return Err(Error::TooShort("position data"));
    }

    // An uncompressed position starts with a digit (latitude degrees).  A
    // compressed position starts with a symbol table character, which is
    // never a digit.
    let first = data[0];
    if first.is_ascii_digit() {
        let (pos, symbol, rest) = parse_uncompressed_position(data)?;

        // Try to parse extensions from comment
        let mut course_speed = None;
        let mut phg = None;
        let mut comment_start = rest;

        if let Some((cs, after)) = parse_course_speed(rest) {
            course_speed = Some(cs);
            comment_start = after;
        } else if let Some((p, after)) = parse_phg(rest) {
            phg = Some(p);
            comment_start = after;
        }

        let comment = String::from_utf8_lossy(comment_start).to_string();

        Ok(Payload::Position(Located {
            pos,
            symbol,
            course_speed,
            extension: phg.map(Extension::Phg),
            comment,
            messaging,
        }))
    } else {
        let (mut located, rest) = parse_compressed_position(data)?;
        located.comment = String::from_utf8_lossy(rest).to_string();
        located.messaging = messaging;
        Ok(Payload::Position(located))
    }
}

fn parse_telemetry(data: &[u8]) -> Payload {
    let s = String::from_utf8_lossy(data);

    // Format: #seq,val1,val2,...
    if !s.starts_with('#') {
        return Payload::UserDefined { raw: format!("T{s}") };
    }

    let parts: Vec<&str> = s[1..].split(',').collect();
    let sequence = parts.first().unwrap_or(&"").to_string();
    let values: Vec<String> = parts.iter().skip(1).map(|s| s.to_string()).collect();

    Payload::Telemetry { sequence, values }
}

pub(crate) fn digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    bytes.iter().try_fold(0u32, |value, &b| {
        let digit = char::from(b).to_digit(10)?;
        value.checked_mul(10)?.checked_add(digit)
    })
}

fn parse_third_party(data: &[u8]) -> Result<Payload, Error> {
    let packet = Tnc2::try_from(data)
        .map_err(|_| Error::InvalidMessage("not a TNC2 line in third-party"))?;
    let inner = parse_own(packet.dst.as_bytes(), &packet.info)?;
    Ok(Payload::ThirdParty { packet, inner: Box::new(inner) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn test_dispatch_position_no_ts() {
        let info = b"!4903.50N/07201.75W-Test";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Position(Located { messaging, comment, .. }) => {
                assert!(!messaging);
                assert_eq!(comment, "Test");
            }
            _ => panic!("Expected Position, got {:?}", result),
        }
    }

    #[test]
    fn test_dispatch_position_messaging() {
        let info = b"=4903.50N/07201.75W-Test";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Position(Located { messaging, .. }) => {
                assert!(messaging);
            }
            _ => panic!("Expected Position"),
        }
    }

    #[test]
    fn test_dispatch_position_with_timestamp() {
        // `/`, then a 7-byte timestamp, then the position
        let info = b"/092345z4903.50N/07201.75W-Test";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Position(Located { messaging, .. }) => {
                assert!(!messaging);
            }
            _ => panic!("Expected Position"),
        }
    }

    #[test]
    fn test_dispatch_message() {
        let info = b":W1AW     :Hello World{123";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Message(msg) => {
                assert_eq!(msg.addressee, "W1AW");
                assert_eq!(msg.text, "Hello World");
            }
            _ => panic!("Expected Message"),
        }
    }

    #[test]
    fn test_dispatch_status() {
        let info = b">Operational";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Status { text } => {
                assert_eq!(text, "Operational");
            }
            _ => panic!("Expected Status"),
        }
    }

    #[test]
    fn test_dispatch_object() {
        let info = b";TestObj  *4903.50N/07201.75W-comment";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Object(crate::types::Object { name, .. }) => {
                assert_eq!(name.as_str(), "TestObj");
            }
            _ => panic!("Expected Object"),
        }
    }

    #[test]
    fn test_dispatch_query() {
        let info = b"?APRS?";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Query { query_type } => {
                assert_eq!(query_type, "APRS?");
            }
            _ => panic!("Expected Query"),
        }
    }

    #[test]
    fn test_dispatch_telemetry() {
        let info = b"T#005,199,000,255,073,123,01100001";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Telemetry { sequence, values, .. } => {
                assert_eq!(sequence, "005");
                assert_eq!(values.len(), 6);
            }
            _ => panic!("Expected Telemetry"),
        }
    }

    #[test]
    fn test_dispatch_third_party() {
        let info = b"}W1AW>APRS,TCPIP*:>Status from IS";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::ThirdParty { packet, inner } => {
                assert_eq!(packet.to_bytes(), b"W1AW>APRS,TCPIP*:>Status from IS"[..]);
                match *inner {
                    Payload::Status { ref text } => {
                        assert_eq!(text, "Status from IS");
                    }
                    _ => panic!("Expected inner Status"),
                }
            }
            _ => panic!("Expected ThirdParty"),
        }
    }

    #[test]
    fn test_dispatch_empty() {
        assert!(parse_aprs_payload(b"APRS  ", b"").is_err());
    }

    fn read(info: &[u8]) -> Payload {
        parse_aprs_payload(b"APRS", info).unwrap()
    }

    #[test]
    fn what_a_station_says_is_the_octets_that_were_sent() {
        assert_eq!(read(b"> caf\xE9 \r"), Payload::Status { text: b" caf\xE9 \r".into() });
        assert_eq!(read(b"? caf\xE9 "), Payload::Query { query_type: b" caf\xE9 ".into() });
        assert_eq!(read(b"{caf\xE9"), Payload::UserDefined { raw: b"caf\xE9".into() });
        assert_eq!(read(b"caf\xE9"), Payload::UserDefined { raw: b"caf\xE9".into() });
        assert_eq!(read(b"Tcaf\xE9"), Payload::UserDefined { raw: b"Tcaf\xE9".into() });
        assert_eq!(
            read(b"T#\xE9,1\xE8,2"),
            Payload::Telemetry {
                sequence: b"\xE9".into(),
                values: vec![b"1\xE8".into(), b"2".into()],
            }
        );
    }

    #[test]
    fn the_comment_of_a_position_report_is_the_octets_that_were_sent() {
        for report in [&b"!4903.50N/07201.75W-caf\xE9 "[..], b"!/5L!!<*e7>7P[caf\xE9 "] {
            let Payload::Position(located) = read(report) else { panic!("expected a position") };
            assert_eq!(located.comment, b"caf\xE9 ");
        }
    }

    #[test]
    fn third_party_traffic_within_third_party_traffic_is_kept_unparsed() {
        let nested = b"}KZ2X>APRS,TCPIP*:>hello";
        assert_eq!(
            parse_aprs_payload(b"APRS", &[b"}W1AW>APRS:", &nested[..]].concat()).ok(),
            Some(Payload::ThirdParty {
                packet: Tnc2::try_from(&[b"W1AW>APRS:", &nested[..]].concat()[..]).unwrap(),
                inner: Box::new(Payload::UserDefined { raw: "}KZ2X>APRS,TCPIP*:>hello".into() }),
            })
        );
    }

    #[test]
    fn a_frame_of_65535_octets_that_is_all_third_party_headers_does_not_exhaust_the_stack() {
        let headers = b"}A>B:".repeat(65_535 / 5);
        assert!(matches!(parse_aprs_payload(b"APRS", &headers), Ok(Payload::ThirdParty { .. })));
    }

    fn octets(length: std::ops::Range<usize>) -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(prop_oneof![b' '..=b'~', any::<u8>()], length)
    }

    fn information() -> impl Strategy<Value = Vec<u8>> {
        let data_type = prop::sample::select(b"!=/@`\x1c'\x1d;):_>T?}{<".to_vec());
        let start = prop::sample::select(vec![
            &b""[..],
            b"4903.50N/07201.75W-",
            b"4903.5 N/07201.75W_",
            b"092345z4903.50N/07201.75W_",
            b"/5L!!<*e7>7P[",
            b"TestObj  *092345z4903.50N/07201.75W-",
            b"Item!/5L!!<*e7>7P[",
            b"W1AW     :",
            b"10090556",
            b"#005,",
            b"W1AW>APRS,TCPIP*:",
            b"W1AW>T7SVVQ:`",
        ]);
        (data_type, start, octets(0..80))
            .prop_map(|(data_type, start, rest)| [&[data_type], start, &rest].concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4096))]

        #[test]
        fn any_information_field_is_a_payload_or_is_refused(
            dst in octets(0..10),
            info in prop_oneof![octets(0..120), information()],
        ) {
            let _ = parse_aprs_payload(&dst, &info);
        }
    }
}

#[cfg(test)]
mod properties;
