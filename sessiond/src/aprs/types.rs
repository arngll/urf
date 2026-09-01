// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS data types.

use std::fmt;

/// A geographic position in decimal degrees.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub lat: f64,
    pub lon: f64,
    /// Number of ambiguous digits (0–4).
    pub ambiguity: u8,
}

impl Position {
    pub fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon, ambiguity: 0 }
    }
}

/// APRS symbol table/overlay and code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Symbol {
    /// `b'/'` for primary, `b'\\'` for secondary, or overlay char.
    pub table: u8,
    /// Symbol code character.
    pub code: u8,
}

impl Symbol {
    pub fn new(table: u8, code: u8) -> Self {
        Self { table, code }
    }
}

/// Course and speed.
#[derive(Debug, Clone, PartialEq)]
pub struct CourseSpeed {
    /// Degrees 0–360.
    pub course: u16,
    /// Speed in knots.
    pub speed: f64,
}

/// Power-Height-Gain descriptor.
#[derive(Debug, Clone, PartialEq)]
pub struct Phg {
    /// Power in watts.
    pub power: u8,
    /// Height above average terrain in feet.
    pub height: u16,
    /// Antenna gain in dB.
    pub gain: u8,
    /// Directivity in degrees (0 = omni).
    pub directivity: u16,
}

/// Weather report fields (all optional).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherReport {
    /// Wind direction in degrees.
    pub wind_dir: Option<u16>,
    /// Sustained wind speed in mph.
    pub wind_speed: Option<u16>,
    /// Wind gust in mph.
    pub wind_gust: Option<u16>,
    /// Temperature in degrees Fahrenheit.
    pub temperature: Option<i16>,
    /// Rainfall last hour in hundredths of inch.
    pub rain_1h: Option<u16>,
    /// Rainfall last 24 hours in hundredths of inch.
    pub rain_24h: Option<u16>,
    /// Rainfall since midnight in hundredths of inch.
    pub rain_midnight: Option<u16>,
    /// Humidity percentage (0–100).
    pub humidity: Option<u8>,
    /// Barometric pressure in tenths of millibar.
    pub pressure: Option<u32>,
    /// Luminosity in watts/m².
    pub luminosity: Option<u16>,
    /// Snowfall in inches.
    pub snow: Option<u16>,
    /// Raw rain counter.
    pub raw_rain: Option<u16>,
}

/// Object or item state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjState {
    Live,
    Killed,
}

/// Parsed APRS message.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub addressee: String,
    pub text: String,
    pub msg_no: Option<String>,
    /// Piggybacked reply-ack number (A6 — APRS reply-ack extension).
    ///
    /// In the `{XX}YY` format, `XX` is the message number and `YY` is
    /// the piggybacked ack for a previously received message.
    pub reply_ack: Option<String>,
}

/// Parsed APRS payload.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// Standard uncompressed position (data types `!`, `/`, `@`, `=`).
    Position {
        pos: Position,
        symbol: Symbol,
        course_speed: Option<CourseSpeed>,
        phg: Option<Phg>,
        comment: String,
        messaging: bool,
    },
    /// Compressed position.
    CompressedPosition {
        pos: Position,
        symbol: Symbol,
        course_speed: Option<CourseSpeed>,
        altitude: Option<f64>,
        comment: String,
        messaging: bool,
    },
    /// MIC-E encoded position (data types `` ` `` or `'`).
    MicE { pos: Position, symbol: Symbol, course_speed: CourseSpeed, status: String },
    /// Object report (`;`).
    Object { name: String, state: ObjState, pos: Position, symbol: Symbol, comment: String },
    /// Item report (`)`).
    Item { name: String, state: ObjState, pos: Position, symbol: Symbol, comment: String },
    /// APRS message (`:addressee:text{msgno`).
    Message(Message),
    /// Message acknowledgement.
    MessageAck { addressee: String, msg_no: String },
    /// Message rejection.
    MessageRej { addressee: String, msg_no: String },
    /// Weather report.
    Weather { pos: Option<Position>, symbol: Option<Symbol>, report: WeatherReport },
    /// Status report (`>`).
    Status { text: String },
    /// Telemetry data (`T#`).
    Telemetry { sequence: String, values: Vec<String> },
    /// Query (`?`).
    Query { query_type: String },
    /// Third-party traffic (`}`).
    ThirdParty { source: String, dst: String, inner: Box<Payload> },
    /// User-defined or unrecognized.
    UserDefined { raw: String },
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ns = if self.lat >= 0.0 { 'N' } else { 'S' };
        let ew = if self.lon >= 0.0 { 'E' } else { 'W' };
        write!(f, "{:.4}{} {:.4}{}", self.lat.abs(), ns, self.lon.abs(), ew)
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.table as char, self.code as char)
    }
}
