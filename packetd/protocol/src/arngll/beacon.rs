// SPDX-License-Identifier: MIT

//! What beacon frames and MAC command frames say.
//!
//! A beacon announces a station and its network: the network
//! protocol number, then the beacon parameters, encoded as CoAP
//! options are (RFC 7252 section 3.1) but with ARNGLL's own numbers,
//! and, when the beacon answers a request that had a nonce, a zero
//! byte and that nonce.  A MAC command is one byte naming it and its
//! own payload: a beacon request, with an optional nonce of at most
//! eight bytes, or a signal report request or response.
//!
//! The specification's example bytes disagree with its tables (a
//! beacon request numbered 7, a network name under 2): the tables
//! are followed here, and what is not understood is kept as it came.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

/// A beacon's payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beacon {
    /// The network protocol number: 1 multi-protocol, 4 IPv4, 5 IPv6,
    /// 6 AR-6LoWPAN, 7 CoAP, 90 to 92 experimental text, voice and
    /// AX.25.  At most 2^21 - 1, three bytes of the variable integer.
    pub protocol: u32,
    /// The beacon parameters, in the order they came.
    pub params: Vec<Param>,
    /// The nonce of the request this answers, when it had one.
    pub nonce: Option<Nonce>,
}

/// A beacon parameter: the even numbers the specification defines,
/// and any other kept as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// 2: what the station can do.
    Caps(Caps),
    /// 4: the network's name, UTF-8, at most 16 bytes.
    NetworkName(String),
    /// 6: the sender's temporary short address.
    Tsa(u16),
    /// 8: the physical layer's most transmissible unit, at least 127.
    PhyMtu(u16),
    /// Any other number, or a defined one with a value of the wrong
    /// shape, as it came.
    Other {
        /// The parameter number.
        number: u16,
        /// The value as it came.
        value: Vec<u8>,
    },
}

/// What a station can do, the Caps parameter's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps {
    /// Bit 0: it relays.
    pub relay: bool,
    /// Bit 1: it coordinates the network.
    pub coordinator: bool,
}

/// A beacon request's nonce: one to eight bytes, echoed in the beacon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nonce(Vec<u8>);

impl Nonce {
    /// A nonce of `bytes`, which is 1 to 8 of them.
    pub fn new(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.is_empty() || bytes.len() > 8 {
            return Err(Error::NonceLength(bytes.len()));
        }
        Ok(Self(bytes.to_vec()))
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A MAC command frame's payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacCommand {
    /// 1: send a beacon, echoing the nonce if there is one.
    BeaconRequest {
        /// The nonce the beacon is to echo, if the request carries one.
        nonce: Option<Nonce>,
    },
    /// 2: report how this frame was received.
    SignalReportRequest,
    /// 3: how the request was received.
    SignalReportResponse(SignalReport),
    /// A command this implementation does not know, as it came.
    Other {
        /// The command number.
        number: u8,
        /// The payload as it came.
        payload: Vec<u8>,
    },
}

/// A signal report, dBm where signed; -128 and 0 mean unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalReport {
    /// Received signal strength, dBm.
    pub rssi: i8,
    /// The noise floor, dBm.
    pub noise_floor: i8,
    /// Link quality indicator, 0 to 255.
    pub lqi: u8,
    /// The power the reported frame was sent at, dBm.
    pub tx_power: i8,
}

/// Why bytes are not a beacon or a MAC command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The payload ended inside a field.
    #[error("payload ends inside a field")]
    Truncated,
    /// The protocol number took more than three bytes.
    #[error("protocol number longer than three bytes")]
    ProtocolTooLong,
    /// A parameter's number or length extension was the reserved 15.
    #[error("parameter with a reserved extension")]
    BadOption,
    /// A nonce of this many bytes, which is not 1 to 8.
    #[error("a nonce is 1 to 8 bytes, not {0}")]
    NonceLength(usize),
    /// A MAC command with no command byte.
    #[error("MAC command frame with no command")]
    NoCommand,
}

/// The most a protocol number can be: three bytes of seven bits.
pub const MAX_PROTOCOL: u32 = (1 << 21) - 1;

const CAPS: u16 = 2;
const NETWORK_NAME: u16 = 4;
const TSA: u16 = 6;
const PHY_MTU: u16 = 8;

impl Beacon {
    /// The bytes of a beacon frame's payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let mut input = bytes;
        let protocol = varint(&mut input)?;
        let mut params = Vec::new();
        let mut number: u16 = 0;
        let mut nonce = None;
        while let Some((&head, rest)) = input.split_first() {
            if head == 0 {
                // The nonce marker: what follows is the nonce.
                nonce = Some(Nonce::new(rest)?);
                break;
            }
            input = rest;
            let delta = extended(u16::from(head >> 4), &mut input)?;
            let length = extended(u16::from(head & 0x0F), &mut input)?;
            number = number.wrapping_add(delta);
            let length = usize::from(length);
            if input.len() < length {
                return Err(Error::Truncated);
            }
            let (value, rest) = input.split_at(length);
            input = rest;
            params.push(Param::of(number, value));
        }
        Ok(Self {
            protocol,
            params,
            nonce,
        })
    }

    /// The payload bytes of this beacon.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, self.protocol.min(MAX_PROTOCOL));
        let mut last: u16 = 0;
        for param in &self.params {
            let (number, value) = param.wire();
            let delta = number.wrapping_sub(last);
            last = number;
            let (delta_nibble, delta_ext) = nibble(delta);
            let (length_nibble, length_ext) = nibble(value.len() as u16);
            out.push((delta_nibble << 4) | length_nibble);
            out.extend(delta_ext);
            out.extend(length_ext);
            out.extend(&value);
        }
        if let Some(nonce) = &self.nonce {
            out.push(0);
            out.extend(nonce.as_bytes());
        }
        out
    }
}

impl Param {
    /// The parameter `number` with `value`, as the tables define it
    /// when the value has the shape they say, and as it came otherwise.
    fn of(number: u16, value: &[u8]) -> Self {
        match (number, value) {
            (CAPS, [flags]) => Self::Caps(Caps {
                relay: flags & 0x01 != 0,
                coordinator: flags & 0x02 != 0,
            }),
            (NETWORK_NAME, text) if text.len() <= 16 => match std::str::from_utf8(text) {
                Ok(name) => Self::NetworkName(name.to_owned()),
                Err(_) => Self::Other {
                    number,
                    value: value.to_vec(),
                },
            },
            (TSA, bytes) if bytes.len() <= 2 => Self::Tsa(be_u16(bytes)),
            (PHY_MTU, bytes) if bytes.len() <= 2 && be_u16(bytes) >= 127 => {
                Self::PhyMtu(be_u16(bytes))
            }
            _ => Self::Other {
                number,
                value: value.to_vec(),
            },
        }
    }

    /// The number and value bytes of this parameter.
    fn wire(&self) -> (u16, Vec<u8>) {
        match self {
            Self::Caps(caps) => (
                CAPS,
                vec![u8::from(caps.relay) | (u8::from(caps.coordinator) << 1)],
            ),
            Self::NetworkName(name) => (NETWORK_NAME, name.as_bytes().to_vec()),
            Self::Tsa(tsa) => (TSA, uint(*tsa)),
            Self::PhyMtu(mtu) => (PHY_MTU, uint(*mtu)),
            Self::Other { number, value } => (*number, value.clone()),
        }
    }
}

impl MacCommand {
    /// The bytes of a MAC command frame's payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let Some((&command, payload)) = bytes.split_first() else {
            return Err(Error::NoCommand);
        };
        Ok(match (command, payload) {
            (1, []) => Self::BeaconRequest { nonce: None },
            (1, nonce) => Self::BeaconRequest {
                nonce: Some(Nonce::new(nonce)?),
            },
            (2, _) => Self::SignalReportRequest,
            (3, [rssi, noise_floor, lqi, tx_power, ..]) => {
                Self::SignalReportResponse(SignalReport {
                    rssi: *rssi as i8,
                    noise_floor: *noise_floor as i8,
                    lqi: *lqi,
                    tx_power: *tx_power as i8,
                })
            }
            (3, _) => return Err(Error::Truncated),
            (number, payload) => Self::Other {
                number,
                payload: payload.to_vec(),
            },
        })
    }

    /// The payload bytes of this command.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::BeaconRequest { nonce } => {
                let mut out = vec![1];
                if let Some(nonce) = nonce {
                    out.extend(nonce.as_bytes());
                }
                out
            }
            Self::SignalReportRequest => vec![2],
            Self::SignalReportResponse(report) => vec![
                3,
                report.rssi as u8,
                report.noise_floor as u8,
                report.lqi,
                report.tx_power as u8,
            ],
            Self::Other { number, payload } => {
                let mut out = vec![*number];
                out.extend(payload);
                out
            }
        }
    }
}

/// An EXI unsigned integer: seven bits a byte, low bits first, the
/// high bit saying another byte follows; at most three bytes here.
fn varint(input: &mut &[u8]) -> Result<u32, Error> {
    let mut value: u32 = 0;
    for i in 0..3 {
        let Some((&byte, rest)) = input.split_first() else {
            return Err(Error::Truncated);
        };
        *input = rest;
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::ProtocolTooLong)
}

fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A CoAP option nibble and its extension: 13 means one more byte
/// (the value less 13), 14 two more (less 269), 15 is reserved.
fn extended(nibble: u16, input: &mut &[u8]) -> Result<u16, Error> {
    match nibble {
        0..=12 => Ok(nibble),
        13 => {
            let Some((&byte, rest)) = input.split_first() else {
                return Err(Error::Truncated);
            };
            *input = rest;
            Ok(u16::from(byte) + 13)
        }
        14 => {
            if input.len() < 2 {
                return Err(Error::Truncated);
            }
            let value = u16::from_be_bytes([input[0], input[1]]);
            *input = &input[2..];
            Ok(value.wrapping_add(269))
        }
        _ => Err(Error::BadOption),
    }
}

fn nibble(value: u16) -> (u8, Vec<u8>) {
    match value {
        0..=12 => (value as u8, Vec::new()),
        13..=268 => (13, vec![(value - 13) as u8]),
        _ => (14, (value - 269).to_be_bytes().to_vec()),
    }
}

/// A CoAP uint: big-endian, no leading zero bytes, empty for zero.
fn uint(value: u16) -> Vec<u8> {
    match value {
        0 => Vec::new(),
        1..=255 => vec![value as u8],
        _ => value.to_be_bytes().to_vec(),
    }
}

fn be_u16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |acc, &b| (acc << 8) | u16::from(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beacon_roundtrips_with_its_parameters_and_nonce() {
        let beacon = Beacon {
            protocol: 6,
            params: vec![
                Param::Caps(Caps {
                    relay: true,
                    coordinator: false,
                }),
                Param::NetworkName("9AM-TALK".into()),
                Param::Tsa(0x0123),
                Param::PhyMtu(255),
                Param::Other {
                    number: 300,
                    value: vec![1, 2, 3],
                },
            ],
            nonce: Some(Nonce::new(&[0x29, 0x18, 0xFA, 0x9C]).unwrap()),
        };
        let bytes = beacon.encode();
        let expected: Vec<u8> = [
            &[0x06][..],   // AR-6LoWPAN
            &[0x21, 0x01], // 2 Caps: relay
            &[0x28],       // 4 Network-Name, 8 bytes
            b"9AM-TALK",
            &[0x22, 0x01, 0x23],                   // 6 TSA
            &[0x21, 0xFF],                         // 8 PHY-MTU
            &[0xE3, 0x00, 0x17, 0x01, 0x02, 0x03], // 300: delta 292 = 269 + 23
            &[0x00, 0x29, 0x18, 0xFA, 0x9C],       // the nonce
        ]
        .concat();
        assert_eq!(bytes, expected);
        assert_eq!(Beacon::parse(&bytes), Ok(beacon));
    }

    #[test]
    fn the_smallest_beacon_is_its_protocol_number() {
        let beacon = Beacon {
            protocol: 90,
            params: vec![],
            nonce: None,
        };
        assert_eq!(beacon.encode(), vec![90]);
        assert_eq!(Beacon::parse(&[90]), Ok(beacon));
    }

    #[test]
    fn the_protocol_number_is_a_variable_integer_of_at_most_three_bytes() {
        let big = Beacon {
            protocol: MAX_PROTOCOL,
            params: vec![],
            nonce: None,
        };
        assert_eq!(big.encode(), vec![0xFF, 0xFF, 0x7F]);
        assert_eq!(Beacon::parse(&[0xFF, 0xFF, 0x7F]), Ok(big));
        assert_eq!(Beacon::parse(&[0x80, 0x01]).map(|b| b.protocol), Ok(128));
        assert_eq!(
            Beacon::parse(&[0xFF, 0xFF, 0xFF, 0x01]),
            Err(Error::ProtocolTooLong)
        );
        assert_eq!(Beacon::parse(&[0x80]), Err(Error::Truncated));
        assert_eq!(Beacon::parse(&[]), Err(Error::Truncated));
    }

    #[test]
    fn a_defined_parameter_of_the_wrong_shape_is_kept_as_it_came() {
        // Caps with two bytes is not Caps.
        let bytes = [0x01, 0x22, 0xAA, 0xBB];
        assert_eq!(
            Beacon::parse(&bytes).unwrap().params,
            vec![Param::Other {
                number: 2,
                value: vec![0xAA, 0xBB]
            }]
        );
        // A PHY-MTU under 127 is not one the specification allows.
        let bytes = [0x01, 0x81, 0x10];
        assert_eq!(
            Beacon::parse(&bytes).unwrap().params,
            vec![Param::Other {
                number: 8,
                value: vec![0x10]
            }]
        );
    }

    #[test]
    fn a_beacon_that_ends_inside_a_parameter_or_with_a_bad_nonce_is_refused() {
        assert_eq!(Beacon::parse(&[0x01, 0x24, 0x41]), Err(Error::Truncated));
        assert_eq!(Beacon::parse(&[0x01, 0xF1, 0x00]), Err(Error::BadOption));
        assert_eq!(Beacon::parse(&[0x01, 0x00]), Err(Error::NonceLength(0)));
        assert_eq!(
            Beacon::parse(&[0x01, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
            Err(Error::NonceLength(9))
        );
    }

    #[test]
    fn mac_commands_roundtrip_by_the_tables() {
        let request = MacCommand::BeaconRequest {
            nonce: Some(Nonce::new(&[0x29, 0x18, 0xFA, 0x9C]).unwrap()),
        };
        assert_eq!(request.encode(), vec![1, 0x29, 0x18, 0xFA, 0x9C]);
        assert_eq!(MacCommand::parse(&[1, 0x29, 0x18, 0xFA, 0x9C]), Ok(request));
        assert_eq!(
            MacCommand::parse(&[1]),
            Ok(MacCommand::BeaconRequest { nonce: None })
        );
        assert_eq!(MacCommand::parse(&[2]), Ok(MacCommand::SignalReportRequest));
        let report = MacCommand::SignalReportResponse(SignalReport {
            rssi: -70,
            noise_floor: -128,
            lqi: 200,
            tx_power: 30,
        });
        assert_eq!(report.encode(), vec![3, 0xBA, 0x80, 200, 30]);
        assert_eq!(MacCommand::parse(&[3, 0xBA, 0x80, 200, 30]), Ok(report));
        assert_eq!(MacCommand::parse(&[3, 1]), Err(Error::Truncated));
        assert_eq!(MacCommand::parse(&[]), Err(Error::NoCommand));
        assert_eq!(
            MacCommand::parse(&[9, 7]),
            Ok(MacCommand::Other {
                number: 9,
                payload: vec![7]
            })
        );
        assert_eq!(
            MacCommand::parse(&[1, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
            Err(Error::NonceLength(9))
        );
    }
}
