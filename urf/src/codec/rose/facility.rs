// SPDX-License-Identifier: ISC

//! The facilities block of a ROSE CALL REQUEST: who is called and who
//! calls, each an X.121 address with an AX.25 callsign and digipeaters.
//!
//! The block is one length byte, then families, each a zero byte and
//! the family number: the national family (0x00) says the calling
//! and called sides' digipeaters (a DIGIS list, the calling side's
//! marked with the H bit, and the older one-per-side items), a
//! random number, and where a call failed; the CCITT family (0x0F)
//! names the called party (DEST NSAP, 0xC9) and the calling party
//! (SRC NSAP, 0xCB), each a NSAP wrapper (`47 00 11 0A`) round the
//! BCD address, then the callsign in ASCII.  Items are X.25's four
//! classes by their top two bits: one, two or three parameter bytes,
//! or a length and that many.  The layout is Linux's
//! (`net/rose/rose_subr.c`, `rose_create_facilities` and
//! `rose_parse_facilities`), byte for byte, and its tolerances:
//! unknown items and families are stepped over.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use winnow::combinator::preceded;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use crate::codec::station::{DecodeError, WireId};
use crate::codec::wire::{self, Input};
use crate::types::rose::Address;
use crate::types::station;

const NATIONAL: u8 = 0x00;
const CCITT: u8 = 0x0F;

const NATIONAL_RAND: u8 = 0x7F;
const NATIONAL_DEST_DIGI: u8 = 0xE9;
const NATIONAL_SRC_DIGI: u8 = 0xEB;
const NATIONAL_FAIL_CALL: u8 = 0xED;
const NATIONAL_FAIL_ADD: u8 = 0xEE;
const NATIONAL_DIGIS: u8 = 0xEF;

const CCITT_DEST_NSAP: u8 = 0xC9;
const CCITT_SRC_NSAP: u8 = 0xCB;

/// The NSAP wrapper Linux writes before the BCD address: AFI 0x47,
/// then `00 11`, then the address's digit count.
const NSAP_PREFIX: [u8; 4] = [0x47, 0x00, 0x11, 0x0A];

const NO_CALLSIGN: &str = "*";

/// The most digipeaters a side may have (Linux ROSE_MAX_DIGIS).
pub(crate) const MAX_DIGIS: usize = 6;

/// A CALL REQUEST's facilities: the two parties, and what else the
/// national family said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facilities {
    /// Who is called: the DEST NSAP, and the digipeaters on its side.
    pub called: Party,
    /// Who calls: the SRC NSAP, and the digipeaters on its side, which
    /// the DIGIS list marks with the H bit.
    pub calling: Party,
    /// The call's id, the national random number, by which a switch
    /// knows a call looping back to it.
    pub rand: Option<u16>,
    /// Where a call failed, as a node clearing it says.
    pub failed: Option<Failed>,
}

/// One party to a call: its X.121 address, its AX.25 callsign, and
/// the digipeaters between it and the ROSE node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party {
    /// Its X.121 address.
    pub address: Address,
    /// Its AX.25 callsign.
    pub call: Option<station::Id>,
    /// The digipeaters between it and the ROSE node.
    pub digis: Vec<station::Id>,
}

/// Where a call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed {
    /// The callsign of the station the call failed at.
    pub call: station::Id,
    /// Its address.
    pub address: Address,
}

/// Why bytes are not a facilities block.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The block, or an item in it, ends before its length says.
    #[error("facilities end inside an item")]
    Truncated,
    /// The length byte says more than the packet has, or nothing.
    #[error("facilities length {0} does not fit the packet")]
    BadLength(usize),
    /// An NSAP item's length is outside 10 to 20.
    #[error("NSAP facility of length {0}, not 10 to 20")]
    BadNsapLength(u8),
    /// A callsign in the block is not one.
    #[error("facility callsign {0:?} is not a callsign")]
    BadCallsign(String),
    /// An address in the block has a digit above nine.
    #[error("facility address with a digit above nine")]
    BadAddress,
    /// A digipeater list that is not whole 7-byte addresses, or has
    /// more than `MAX_DIGIS` on a side.
    #[error("facility digipeater list is malformed")]
    BadDigis,
    /// The block names no called party, or no calling one.
    #[error("facilities name no called or calling party")]
    NoParty,
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of an item is wanted and none is left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::Truncated
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, DecodeError> for Error {
    fn from_external_error(_: &Input<'a>, _: DecodeError) -> Self {
        Self::BadDigis
    }
}

impl<'a> FromExternalError<Input<'a>, crate::types::rose::ParseError> for Error {
    fn from_external_error(_: &Input<'a>, _: crate::types::rose::ParseError) -> Self {
        Self::BadAddress
    }
}

/// What the national family said, before the parties are whole.
#[derive(Default)]
struct National {
    rand: Option<u16>,
    calling_digis: Vec<station::Id>,
    called_digis: Vec<station::Id>,
    listed: bool,
    fail_call: Option<station::Id>,
    fail_address: Option<Address>,
}

impl Facilities {
    /// The facilities at the front of `bytes`, and what follows them:
    /// the call user data.
    pub fn parse(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let mut input = Input::new(bytes);
        let block = block(&mut input)?;
        let after: &[u8] = *input;
        let mut national = National::default();
        let mut called: Option<(Address, Option<station::Id>)> = None;
        let mut calling: Option<(Address, Option<station::Id>)> = None;
        items(block, |family, code, value| {
            match family {
                NATIONAL => national.item(code, value)?,
                CCITT => match code {
                    CCITT_DEST_NSAP => called = Some(nsap(value)?),
                    CCITT_SRC_NSAP => calling = Some(nsap(value)?),
                    _ => {}
                },
                _ => {}
            }
            Ok(())
        })?;
        let (Some(called), Some(calling)) = (called, calling) else {
            return Err(Error::NoParty);
        };
        let failed = match (national.fail_call, national.fail_address) {
            (Some(call), Some(address)) => Some(Failed { call, address }),
            _ => None,
        };
        Ok((
            Self {
                called: Party { address: called.0, call: called.1, digis: national.called_digis },
                calling: Party {
                    address: calling.0,
                    call: calling.1,
                    digis: national.calling_digis,
                },
                rand: national.rand,
                failed,
            },
            after,
        ))
    }

    /// The block as Linux writes it: the length byte, the national
    /// family when there is anything for it, then the CCITT family
    /// with the called and the calling party.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0];
        let has_digis = !self.calling.digis.is_empty() || !self.called.digis.is_empty();
        if self.rand.is_some() || has_digis || self.failed.is_some() {
            out.extend([0x00, NATIONAL]);
            if let Some(rand) = self.rand {
                out.push(NATIONAL_RAND);
                out.extend(rand.to_be_bytes());
            }
            if has_digis {
                let calling = self.calling.digis.iter().take(MAX_DIGIS);
                let called = self.called.digis.iter().take(MAX_DIGIS);
                out.push(NATIONAL_DIGIS);
                out.push(
                    u8::try_from(7 * (calling.len() + called.len()))
                        .expect("a facility fits its length byte"),
                );
                for digi in calling {
                    out.extend(WireId::new(*digi, true).encode(false));
                }
                for digi in called {
                    out.extend(WireId::new(*digi, false).encode(false));
                }
            }
            if let Some(first) = self.calling.digis.first() {
                out.push(NATIONAL_SRC_DIGI);
                out.push(7);
                out.extend(WireId::new(*first, false).encode(false));
            }
            if let Some(first) = self.called.digis.first() {
                out.push(NATIONAL_DEST_DIGI);
                out.push(7);
                out.extend(WireId::new(*first, false).encode(false));
            }
            if let Some(failed) = &self.failed {
                failed.put(&mut out);
            }
        }
        out.extend([0x00, CCITT]);
        put_nsap(&mut out, CCITT_DEST_NSAP, &self.called);
        put_nsap(&mut out, CCITT_SRC_NSAP, &self.calling);
        out[0] = u8::try_from(out.len() - 1).expect("a facility fits its length byte");
        out
    }
}

impl Failed {
    /// Where a call failed, from the facility block of a CLEAR
    /// REQUEST, or `None` where the block does not say.
    ///
    /// A clear's block is not a call's: it names no parties, the call
    /// having got no further than the node that says this, so
    /// [`Facilities::parse`] would refuse it and does not read it.
    pub fn parse(bytes: &[u8]) -> Result<Option<Self>, Error> {
        let block = block(&mut Input::new(bytes))?;
        let mut national = National::default();
        items(block, |family, code, value| {
            if family == NATIONAL {
                national.item(code, value)?;
            }
            Ok(())
        })?;
        Ok(match (national.fail_call, national.fail_address) {
            (Some(call), Some(address)) => Some(Self { call, address }),
            _ => None,
        })
    }

    /// The facility block a node clearing a call sends to say where the
    /// call failed: the national family with the callsign and the
    /// address, and nothing else.  There are no parties to describe,
    /// the call having got no further than here.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0, 0x00, NATIONAL];
        self.put(&mut out);
        out[0] = u8::try_from(out.len() - 1).expect("a facility fits its length byte");
        out
    }

    /// The two national items that say where the call failed.
    fn put(&self, out: &mut Vec<u8>) {
        out.push(NATIONAL_FAIL_CALL);
        out.push(7);
        out.extend(WireId::new(self.call, false).encode(false));
        out.push(NATIONAL_FAIL_ADD);
        out.push(1 + 5);
        out.push(0x0A);
        out.extend(self.address.as_bytes());
    }
}

/// The facility block at the front of `input`, by its length byte:
/// one that says nothing, or more than the packet has, is refused.
fn block<'a>(input: &mut Input<'a>) -> Result<&'a [u8], Error> {
    let length = binary::u8.parse_next(input).map_err(|_: Error| Error::BadLength(0))?;
    if length == 0 {
        return Err(Error::BadLength(0));
    }
    token::take(usize::from(length))
        .parse_next(input)
        .map_err(|_: Error| Error::BadLength(usize::from(length)))
}

/// Every item of every family in `block`, to `each` as (family,
/// code, value).  A family is a zero byte and its number, then items
/// to the next zero byte; anything else ends the reading, as Linux
/// stops there.
fn items(
    block: &[u8],
    mut each: impl FnMut(u8, u8, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut input = Input::new(block);
    while input.len() >= 2 && input.first() == Some(&0) {
        let family = preceded(binary::u8, binary::u8).parse_next(&mut input)?;
        while input.first().is_some_and(|&b| b != 0) {
            let (code, value) = item(family).parse_next(&mut input)?;
            each(family, code, value)?;
        }
    }
    Ok(())
}

impl National {
    fn item(&mut self, code: u8, value: &[u8]) -> Result<(), Error> {
        match code {
            NATIONAL_RAND => {
                if let [hi, lo] = value {
                    self.rand = Some(u16::from_be_bytes([*hi, *lo]));
                }
            }
            // The one-per-side items count only until a list is seen.
            NATIONAL_SRC_DIGI if !self.listed => {
                self.calling_digis = vec![digi(value)?];
            }
            NATIONAL_DEST_DIGI if !self.listed => {
                self.called_digis = vec![digi(value)?];
            }
            NATIONAL_DIGIS => {
                if !value.len().is_multiple_of(7) {
                    return Err(Error::BadDigis);
                }
                self.listed = true;
                self.calling_digis.clear();
                self.called_digis.clear();
                let mut input = Input::new(value);
                while !input.is_empty() {
                    let (wire, _) = WireId::parser::<Error>(&mut input)?;
                    let side =
                        if wire.c_or_h { &mut self.calling_digis } else { &mut self.called_digis };
                    if side.len() >= MAX_DIGIS {
                        return Err(Error::BadDigis);
                    }
                    side.push(wire.id);
                }
            }
            NATIONAL_FAIL_CALL => self.fail_call = Some(digi(value)?),
            NATIONAL_FAIL_ADD => {
                self.fail_address =
                    Some(preceded(binary::u8, address).parse_next(&mut Input::new(value))?);
            }
            _ => {}
        }
        Ok(())
    }
}

/// One item of `family`: its code, and its parameter bytes by the
/// code's class: one, two or three of them, or a length and that
/// many, which for an NSAP is 10 to 20.
fn item<'a>(family: u8) -> impl Parser<Input<'a>, (u8, &'a [u8]), Error> {
    move |input: &mut Input<'a>| {
        let code = binary::u8.parse_next(input)?;
        let value = match code & 0xC0 {
            0x00 => token::take(1usize).parse_next(input)?,
            0x40 => token::take(2usize).parse_next(input)?,
            0x80 => token::take(3usize).parse_next(input)?,
            _ => {
                let length = binary::u8.parse_next(input)?;
                if family == CCITT && !(10..=20).contains(&length) {
                    return Err(Error::BadNsapLength(length));
                }
                token::take(usize::from(length)).parse_next(input)?
            }
        };
        Ok((code, value))
    }
}

/// A NSAP item's value: one byte Linux writes and does not read, the
/// four-byte wrapper, the BCD address, then the callsign.
fn nsap(value: &[u8]) -> Result<(Address, Option<station::Id>), Error> {
    let (address, text) =
        preceded(token::take(5usize), (address, token::rest)).parse_next(&mut Input::new(value))?;
    let text = std::str::from_utf8(text)
        .map_err(|_| Error::BadCallsign(String::from_utf8_lossy(text).into_owned()))?;
    Ok((address, callsign(text)?))
}

fn callsign(text: &str) -> Result<Option<station::Id>, Error> {
    if text == NO_CALLSIGN {
        return Ok(None);
    }
    station::Id::try_from(text).map(Some).map_err(|_| Error::BadCallsign(text.to_owned()))
}

fn callsign_text(call: Option<station::Id>) -> String {
    call.map_or_else(
        || NO_CALLSIGN.to_owned(),
        |id| format!("{}-{}", id.callsign(), u8::from(id.ssid())),
    )
}

fn put_nsap(out: &mut Vec<u8>, code: u8, party: &Party) {
    let call = callsign_text(party.call);
    out.push(code);
    out.push(u8::try_from(call.len() + 10).expect("a facility fits its length byte"));
    out.push(u8::try_from((call.len() + 9) * 2).expect("a facility fits its length byte"));
    out.extend(NSAP_PREFIX);
    out.extend(party.address.as_bytes());
    out.extend(call.as_bytes());
}

/// Five BCD bytes as an address.
fn address(input: &mut Input<'_>) -> Result<Address, Error> {
    wire::array::<5, _>.try_map(Address::from_bytes).parse_next(input)
}

/// A digipeater item's value: an address subfield, whatever follows
/// it.
fn digi(value: &[u8]) -> Result<station::Id, Error> {
    let (wire, _) = WireId::parser::<Error>(&mut Input::new(value))?;
    Ok(wire.id)
}

#[cfg(test)]
mod tests;
