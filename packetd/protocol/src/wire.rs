// SPDX-License-Identifier: ISC

//! What every parser in this crate reads from, and how it fails.
//!
//! A wire parser is a function `fn(&mut Input<'_>) -> Result<T, E>`
//! composed from winnow's primitives and combinators.  `Input` knows
//! how far it has read, so a parser that must say where a frame
//! stopped short, or how long it was, asks the stream ([`at`] and
//! [`whole`]) rather than being handed the length by its caller.
//!
//! Each module's error type implements winnow's `ParserError` itself:
//! there is no `ErrMode`, no cut, and no backtracking, because a wire
//! format is decided by the bytes read so far.  `from_input` is the
//! only error winnow raises on its own.  In a wire format a parser
//! reaches it only when a consuming primitive runs out of bytes, so
//! the impl maps it to that module's shortness variant and nothing
//! else, and a primitive whose failure would mean something other
//! than what `from_input` says (`literal`, `verify`, `one_of`, `eof`
//! mid-input) is not used: the byte is read and checked in the open.
//! A parser whose every failure means one thing may say so in
//! `from_input` and use the primitives freely.
//!
//! A parser shared by modules with different error types (an address
//! subfield, a node address) is generic over [`Error`], so shortness
//! is the caller's and what the shared parser finds wrong arrives
//! through `FromExternalError`.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use winnow::binary;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::stream::{LocatingSlice, Location, Stream};

/// The bytes a parser reads, knowing how far it has read.
pub(crate) type Input<'a> = LocatingSlice<&'a [u8]>;

/// An error a shared parser can report through: the caller's, which
/// says shortness its own way and takes `External` for what the
/// shared parser finds wrong.
pub(crate) trait Error<'a, External>:
    ParserError<Input<'a>> + FromExternalError<Input<'a>, External>
{
}

impl<'a, External, E> Error<'a, External> for E where
    E: ParserError<Input<'a>> + FromExternalError<Input<'a>, External>
{
}

/// Where the next byte would be read: what a shortness error names
/// when its module reports a position.
pub(crate) fn at(input: &Input<'_>) -> usize {
    input.current_token_start()
}

/// The length of what is being parsed, read and unread together: what
/// a shortness error names when its module reports the frame's length.
pub(crate) fn whole(input: &Input<'_>) -> usize {
    input.current_token_start() + input.eof_offset()
}

/// The next `N` bytes as an array: `N` reads, so the length is the
/// type's and a stream that ends first says so through `E`.
pub(crate) fn array<'a, const N: usize, E: ParserError<Input<'a>>>(
    input: &mut Input<'a>,
) -> Result<[u8; N], E> {
    let mut out = [0u8; N];
    for slot in &mut out {
        *slot = binary::u8.parse_next(input)?;
    }
    Ok(out)
}
