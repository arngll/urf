// SPDX-License-Identifier: ISC

//! The input and error types of every wire parser here and in packetd's `protocol`.
//!
//! A wire parser is a function `fn(&mut Input<'_>) -> Result<T, E>`
//! composed from winnow's primitives and combinators.  `Input` knows
//! how far it has been read, so a parser that must report where a frame
//! stopped short, or how long it was, asks the stream ([`at`] and
//! [`whole`]) instead of being given the length by its caller.
//!
//! Each module's error type implements winnow's `ParserError` itself:
//! there is no `ErrMode`, no cut, and no backtracking, because a wire
//! format is decided by the bytes read so far.  `from_input` is the
//! only error winnow raises on its own.  A parser that only reads bytes
//! reaches it when the input runs out, so the impl maps it to that
//! module's variant for a short input.  For that to stay true, a
//! primitive that can fail for another reason (`literal`, `verify`,
//! `one_of`, `eof` mid-input) is not used; the parser reads the byte and
//! checks it explicitly.  A parser all of whose failures mean the same
//! thing may return that error from `from_input` and use any primitive.
//!
//! A parser shared by modules with different error types (an address
//! subfield, a node address) is generic over [`Error`].  The caller's
//! error type then reports a short read, and receives what the shared
//! parser finds wrong through `FromExternalError`.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use winnow::binary;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::stream::{LocatingSlice, Location, Stream};

/// The bytes a parser reads, knowing how far it has read.
pub type Input<'a> = LocatingSlice<&'a [u8]>;

/// The error type a caller gives a shared parser.  It reports a short read
/// in its own way, and is converted from `External` for anything else the
/// shared parser finds wrong.
pub trait Error<'a, External>:
    ParserError<Input<'a>> + FromExternalError<Input<'a>, External>
{
}

impl<'a, External, E> Error<'a, External> for E where
    E: ParserError<Input<'a>> + FromExternalError<Input<'a>, External>
{
}

/// The position of the next byte to be read, for an error that reports
/// where the input stopped short.
pub fn at(input: &Input<'_>) -> usize {
    input.current_token_start()
}

/// The length of what is being parsed, read and unread together, for an
/// error that reports how long a short input was.
pub fn whole(input: &Input<'_>) -> usize {
    input.current_token_start() + input.eof_offset()
}

/// The next `N` bytes as an array.  Input that ends first is reported
/// through `E`.
pub fn array<'a, const N: usize, E: ParserError<Input<'a>>>(
    input: &mut Input<'a>,
) -> Result<[u8; N], E> {
    let mut out = [0u8; N];
    for slot in &mut out {
        *slot = binary::u8.parse_next(input)?;
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod strategy;
