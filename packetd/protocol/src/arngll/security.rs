//! Sealing and opening secured ARNGLL frames with AES-128 in OCB mode,
//! as the specification's security suite has it (ukza-3fe).
//!
//! Both work on a frame's bytes as they are on the air, not on
//! [`FrameInfo`]: the MIC covers the header octet for octet, and a
//! station may send an address longer than it needs, which re-encoding
//! would shorten.
//!
//! Design: [arngll-security](/docs/packetd/design/arngll-security.md)

use std::fmt;

use aes::Aes128;
use aes::cipher::consts::{U4, U8, U12, U13, U16};
use ocb3::{AeadInOut, KeyInit, Ocb3};

use super::frame::{self, Direction, FrameInfo, MicLen, Spans};

/// An AES-128 key: the one two stations share, or one of a set.
#[derive(Clone, PartialEq, Eq)]
pub struct Key([u8; 16]);

impl Key {
    /// The key these octets are.
    pub fn new(octets: [u8; 16]) -> Self {
        Self(octets)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

/// Why a frame could not be sealed or opened.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The bytes are not an ARNGLL frame.
    #[error(transparent)]
    Frame(#[from] frame::Error),
    /// The frame has no security header to seal or open it by.
    #[error("the ARNGLL frame is not secured")]
    NotSecured,
    /// The MIC does not check: the frame was altered, or sealed with
    /// another key.
    #[error("the ARNGLL frame's MIC does not check")]
    Forged,
    /// The frame is longer than OCB seals.
    #[error("{0} octets is too long to seal")]
    TooLong(usize),
}

/// Where the parts of a secured frame are in its bytes, as the parser
/// found them, and what the security control field says of them.
struct Layout {
    spans: Spans,
    encrypted: bool,
    mic_len: MicLen,
}

impl Layout {
    /// The layout of `wire`, and the frame it is.
    fn of(wire: &[u8]) -> Result<(Self, FrameInfo), Error> {
        let (info, spans) = FrameInfo::parse_spanned(wire)?;
        let (Some(security), Some(spans)) = (info.security(), spans) else {
            return Err(Error::NotSecured);
        };
        let layout = Self { spans, encrypted: security.encrypted, mic_len: security.mic.len() };
        Ok((layout, info))
    }

    /// The nonce: `SRCADDR` padded with zeros to 8 octets, `SCF`, `FCNT`.
    fn nonce(&self, wire: &[u8]) -> [u8; 13] {
        let mut nonce = [0; 13];
        nonce[..self.spans.src.len()].copy_from_slice(&wire[self.spans.src.clone()]);
        nonce[8] = wire[self.spans.scf];
        nonce[9..].copy_from_slice(&wire[self.spans.counter.clone()]);
        nonce
    }

    /// The associated data: the head and `SCF`, and the payload too
    /// when it is not encrypted.
    fn associated(&self, wire: &[u8]) -> Vec<u8> {
        let mut data = frame::with_direction(&wire[self.spans.head.clone()], Direction::Inbound);
        data.push(wire[self.spans.scf]);
        if !self.encrypted {
            data.extend_from_slice(&wire[self.spans.payload.clone()]);
        }
        data
    }
}

/// What OCB takes in place: the payload when it is encrypted, and
/// nothing when it is only authenticated.
fn in_place(encrypted: bool, payload: &mut [u8]) -> &mut [u8] {
    if encrypted { payload } else { &mut [] }
}

/// Seal `wire`, an encoded secured frame whose MIC is unsealed: the MIC
/// is filled in, and an encrypted frame's payload is encrypted.
pub fn seal(key: &Key, wire: &mut [u8]) -> Result<(), Error> {
    let length = wire.len();
    let (layout, _) = Layout::of(wire)?;
    let nonce = layout.nonce(wire);
    let associated = layout.associated(wire);
    let (front, mic) = wire.split_at_mut(layout.spans.mic.start);
    let buffer = in_place(layout.encrypted, &mut front[layout.spans.payload.clone()]);
    macro_rules! sealed {
        ($tag:ty) => {{
            let ocb = Ocb3::<Aes128, U13, $tag>::new(&key.0.into());
            let tag = ocb
                .encrypt_inout_detached(&nonce.into(), &associated, buffer.into())
                .map_err(|_| Error::TooLong(length))?;
            mic.copy_from_slice(&tag);
        }};
    }
    match layout.mic_len {
        MicLen::Octets4 => sealed!(U4),
        MicLen::Octets8 => sealed!(U8),
        MicLen::Octets12 => sealed!(U12),
        MicLen::Octets16 => sealed!(U16),
    }
    Ok(())
}

/// Open `wire`, a secured frame as it was heard: the frame, and its
/// payload decrypted if it was encrypted, when the MIC checks.
pub fn open(key: &Key, wire: &[u8]) -> Result<(FrameInfo, Vec<u8>), Error> {
    let (layout, info) = Layout::of(wire)?;
    let nonce = layout.nonce(wire);
    let associated = layout.associated(wire);
    let mut payload = wire[layout.spans.payload.clone()].to_vec();
    let buffer = in_place(layout.encrypted, &mut payload);
    let mic = &wire[layout.spans.mic.clone()];
    macro_rules! opened {
        ($tag:ty) => {{
            let ocb = Ocb3::<Aes128, U13, $tag>::new(&key.0.into());
            let tag = mic.try_into().map_err(|_| Error::Forged)?;
            ocb.decrypt_inout_detached(&nonce.into(), &associated, buffer.into(), tag)
                .map_err(|_| Error::Forged)?;
        }};
    }
    match layout.mic_len {
        MicLen::Octets4 => opened!(U4),
        MicLen::Octets8 => opened!(U8),
        MicLen::Octets12 => opened!(U12),
        MicLen::Octets16 => opened!(U16),
    }
    Ok((info, payload))
}
#[cfg(test)]
mod tests;
