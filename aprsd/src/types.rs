// SPDX-License-Identifier: ISC

//! APRS data types.

use urf::types::aprs::{CourseSpeed, Symbol};
use urf::types::geo::Position;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected a name of 1 to 9 printable characters")]
pub struct BadObjectName;

impl ObjectName {
    pub fn parse(text: &str) -> Result<Self, BadObjectName> {
        let printable = text.bytes().all(|b| (b' '..=b'~').contains(&b));
        if (1..=9).contains(&text.len()) && printable && !text.ends_with(' ') {
            Ok(Self(text.to_owned()))
        } else {
            Err(BadObjectName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub name: ObjectName,
    pub state: ObjState,
    pub pos: Position,
    pub symbol: Symbol,
    pub comment: String,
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

#[derive(Debug, Clone, PartialEq)]
pub struct Located {
    pub pos: Position,
    pub symbol: Symbol,
    pub course_speed: Option<CourseSpeed>,
    pub extension: Option<Extension>,
    pub comment: String,
    pub messaging: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Extension {
    Phg(Phg),
    Altitude(f64),
}

/// Parsed APRS payload.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// A position report: uncompressed, compressed (data types `!`,
    /// `/`, `@`, `=`) or MIC-E (`` ` `` or `'`).
    Position(Located),
    /// Object report (`;`).
    Object(Object),
    /// Item report (`)`).
    Item(Object),
    /// APRS message (`:addressee:text{msgno`).
    Message(Message),
    /// Message acknowledgment.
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
