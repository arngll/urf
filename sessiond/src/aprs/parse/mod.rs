// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS payload parsing.
//!
//! The main entry point is [`parse_aprs_payload`] which dispatches on the
//! first byte of the information field to the appropriate sub-parser.

pub mod message;
pub mod mice;
pub mod object;
pub mod position;
pub mod weather;

use crate::aprs::error::Error;
use crate::aprs::types::Payload;
use position::{
    parse_compressed_position, parse_course_speed, parse_phg, parse_uncompressed_position,
};

/// Parse an APRS information field into a structured payload.
///
/// `dst` is the raw destination callsign (6 chars, for MIC-E decoding).
/// `info` is the information field bytes (after the PID byte in AX.25).
pub fn parse_aprs_payload(dst: &[u8], info: &[u8]) -> Result<Payload, Error> {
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
        // MIC-E (current data)
        b'`' | b'\x1c' => {
            let (pos, sym, cs, status) = mice::decode_mic_e(dst, payload)?;
            Ok(Payload::MicE { pos, symbol: sym, course_speed: cs, status })
        }
        // MIC-E (old data)
        b'\'' | b'\x1d' => {
            let (pos, sym, cs, status) = mice::decode_mic_e(dst, payload)?;
            Ok(Payload::MicE { pos, symbol: sym, course_speed: cs, status })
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
        b'T' => parse_telemetry(payload),
        // Query
        b'?' => {
            let query_type = String::from_utf8_lossy(payload).trim().to_string();
            Ok(Payload::Query { query_type })
        }
        // Third-party traffic
        b'}' => parse_third_party(payload),
        // User-defined
        b'{' | b'<' => {
            let raw = String::from_utf8_lossy(payload).to_string();
            Ok(Payload::UserDefined { raw })
        }
        _ => {
            // Try as position (some implementations omit data type byte)
            let raw = String::from_utf8_lossy(info).to_string();
            Ok(Payload::UserDefined { raw })
        }
    }
}

/// Parse a position report, determining if it's compressed or uncompressed.
fn parse_position_report(data: &[u8], messaging: bool) -> Result<Payload, Error> {
    if data.is_empty() {
        return Err(Error::TooShort("position data"));
    }

    // Compressed positions start with a symbol table char in range `!`..`~`
    // but NOT a digit (digits indicate uncompressed lat).
    // Uncompressed positions start with a digit (latitude degrees).
    let first = data[0];
    if first.is_ascii_digit() {
        // Uncompressed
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

        Ok(Payload::Position { pos, symbol, course_speed, phg, comment, messaging })
    } else {
        // Compressed
        let (pos, symbol, cs, alt, rest) = parse_compressed_position(data)?;
        let comment = String::from_utf8_lossy(rest).to_string();

        Ok(Payload::CompressedPosition {
            pos,
            symbol,
            course_speed: cs,
            altitude: alt,
            comment,
            messaging,
        })
    }
}

fn parse_telemetry(data: &[u8]) -> Result<Payload, Error> {
    let s = String::from_utf8_lossy(data);

    // Format: #seq,val1,val2,...
    if !s.starts_with('#') {
        return Ok(Payload::UserDefined { raw: format!("T{s}") });
    }

    let parts: Vec<&str> = s[1..].split(',').collect();
    let sequence = parts.first().unwrap_or(&"").to_string();
    let values: Vec<String> = parts.iter().skip(1).map(|s| s.to_string()).collect();

    Ok(Payload::Telemetry { sequence, values })
}

fn parse_third_party(data: &[u8]) -> Result<Payload, Error> {
    // Format: SOURCE>DEST,path:payload
    // Find the '>' separator for source>dst
    let s = String::from_utf8_lossy(data);

    let gt_pos = s.find('>').ok_or(Error::InvalidMessage("no > in third-party"))?;
    let source = s[..gt_pos].to_string();

    let rest = &s[gt_pos + 1..];
    // Find ':' that separates path from info
    let colon_pos = rest.find(':').ok_or(Error::InvalidMessage("no : in third-party"))?;

    // Dest is everything before first comma or colon
    let dst_path = &rest[..colon_pos];
    let dst = dst_path.split(',').next().unwrap_or("").to_string();

    let inner_info = &data[gt_pos + 1 + colon_pos + 1..];
    let inner = parse_aprs_payload(dst.as_bytes(), inner_info)?;

    Ok(Payload::ThirdParty { source, dst, inner: Box::new(inner) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dispatch_position_no_ts() {
        let info = b"!4903.50N/07201.75W-Test";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Position { messaging, comment, .. } => {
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
            Payload::Position { messaging, .. } => {
                assert!(messaging);
            }
            _ => panic!("Expected Position"),
        }
    }

    #[test]
    fn test_dispatch_position_with_timestamp() {
        // / + 7 byte timestamp + position
        let info = b"/092345z4903.50N/07201.75W-Test";
        let result = parse_aprs_payload(b"APRS  ", info).unwrap();
        match result {
            Payload::Position { messaging, .. } => {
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
            Payload::Object { name, .. } => {
                assert_eq!(name, "TestObj");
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
            Payload::ThirdParty { source, dst, inner } => {
                assert_eq!(source, "W1AW");
                assert_eq!(dst, "APRS");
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
}
