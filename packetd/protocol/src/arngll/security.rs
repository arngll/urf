//! Sealing and opening secured ARNGLL frames with AES-128 in OCB mode,
//! as the specification's security suite has it (ukza-3fe).
//!
//! Both work on a frame's bytes as they are on the air, not on
//! [`FrameInfo`]: the MIC covers the header octet for octet, and a
//! station may send an address longer than it needs, which re-encoding
//! would shorten.
//!
//! Design: [arngll-security](../../../docs/design/arngll-security.md)

use std::fmt;
use std::ops::Range;

use aes::Aes128;
use aes::cipher::consts::{U4, U8, U12, U13, U16};
use ocb3::{AeadInOut, KeyInit, Ocb3};

use super::frame::{self, FcfLsb, FcfMsb, FrameInfo, KeyId, MicLen};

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The bytes are not an ARNGLL frame.
    Frame(frame::Error),
    /// The frame has no security header to seal or open it by.
    NotSecured,
    /// The MIC does not check: the frame was altered, or sealed with
    /// another key.
    Forged,
    /// The frame is longer than OCB seals.
    TooLong(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(e) => e.fmt(f),
            Self::NotSecured => f.write_str("the ARNGLL frame is not secured"),
            Self::Forged => f.write_str("the ARNGLL frame's MIC does not check"),
            Self::TooLong(octets) => write!(f, "{octets} octets is too long to seal"),
        }
    }
}

impl std::error::Error for Error {}

/// Where the parts of a secured frame are in its bytes, read from its
/// FCF rather than from the addresses it names.
struct Layout {
    /// `FCF || NETID || DSTADDR || SRCADDR`, which the MIC covers.
    head: Range<usize>,
    src: Range<usize>,
    scf: usize,
    counter: Range<usize>,
    payload: Range<usize>,
    mic: Range<usize>,
    encrypted: bool,
    mic_len: MicLen,
}

impl Layout {
    /// The layout of `wire`, and the frame it is.
    fn of(wire: &[u8]) -> Result<(Self, FrameInfo), Error> {
        let (info, _) = FrameInfo::parse(wire).map_err(Error::Frame)?;
        let security = info.security().ok_or(Error::NotSecured)?;
        let msb = FcfMsb::from_bits(wire[0]);
        let lsb = FcfLsb::from_bits(wire[1]);
        let octets = |code: u8| (usize::from(code) + 1) * 2;
        let src_start = 2 + if lsb.netid() { 2 } else { 0 } + octets(msb.dst_len());
        let head_end = src_start + octets(msb.src_len());
        let scf = head_end
            + if lsb.relay() {
                octets(lsb.relay_len())
            } else {
                0
            };
        let counter = scf + 1..scf + 5;
        let payload_start = counter.end
            + match security.key {
                KeyId::Pair => 0,
                KeyId::Index(_) => 1,
            };
        let mic_start = wire.len() - security.mic.len().octets();
        let layout = Self {
            head: 0..head_end,
            src: src_start..head_end,
            scf,
            counter,
            payload: payload_start..mic_start,
            mic: mic_start..wire.len(),
            encrypted: security.encrypted,
            mic_len: security.mic.len(),
        };
        Ok((layout, info))
    }

    /// The nonce: `SRCADDR` padded with zeros to 8 octets, `SCF`, `FCNT`.
    fn nonce(&self, wire: &[u8]) -> [u8; 13] {
        let mut nonce = [0; 13];
        nonce[..self.src.len()].copy_from_slice(&wire[self.src.clone()]);
        nonce[8] = wire[self.scf];
        nonce[9..].copy_from_slice(&wire[self.counter.clone()]);
        nonce
    }

    /// The associated data: the head and `SCF`, and the payload too
    /// when it is not encrypted.
    fn associated(&self, wire: &[u8]) -> Vec<u8> {
        let mut data = wire[self.head.clone()].to_vec();
        data.push(wire[self.scf]);
        if !self.encrypted {
            data.extend_from_slice(&wire[self.payload.clone()]);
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
    let (layout, _) = Layout::of(wire)?;
    let nonce = layout.nonce(wire);
    let associated = layout.associated(wire);
    let (front, mic) = wire.split_at_mut(layout.mic.start);
    let buffer = in_place(layout.encrypted, &mut front[layout.payload.clone()]);
    macro_rules! sealed {
        ($tag:ty) => {{
            let ocb = Ocb3::<Aes128, U13, $tag>::new(&key.0.into());
            let tag = ocb
                .encrypt_inout_detached(&nonce.into(), &associated, buffer.into())
                .map_err(|_| Error::TooLong(associated.len()))?;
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
    let mut payload = wire[layout.payload.clone()].to_vec();
    let buffer = in_place(layout.encrypted, &mut payload);
    let mic = &wire[layout.mic.clone()];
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
mod tests {
    use super::*;
    use crate::arngll::{Direction, KeyId, MicLen, Security};
    use crate::hamaddr::HamAddr;

    fn addr(call: &str) -> HamAddr {
        HamAddr::try_from_callsign(call).unwrap()
    }

    fn key() -> Key {
        Key::new(*b"a key of sixteen")
    }

    /// A frame from N6NFI to N6DRC saying "hello", secured as
    /// `security` says, encoded and not yet sealed.
    fn unsealed(security: Security) -> Vec<u8> {
        FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None)
            .with_security(Some(security))
            .to_vec(b"hello")
    }

    fn encrypted() -> Security {
        Security {
            encrypted: true,
            ..Security::authenticated(KeyId::Pair, 7, MicLen::Octets12)
        }
    }

    #[test]
    fn a_frame_sealed_for_authentication_opens_to_what_was_sealed() {
        let mut wire = unsealed(Security::authenticated(
            KeyId::Index(3),
            42,
            MicLen::Octets8,
        ));
        seal(&key(), &mut wire).unwrap();

        let (heard, payload) = FrameInfo::parse(&wire).unwrap();
        assert_eq!(payload, b"hello", "authenticated, not encrypted");
        assert_ne!(heard.security().unwrap().mic.as_bytes(), &[0; 8]);
        assert_eq!(open(&key(), &wire), Ok((heard, b"hello".to_vec())));
    }

    #[test]
    fn an_encrypted_frame_hides_its_payload_and_opens_to_it() {
        let mut wire = unsealed(encrypted());
        seal(&key(), &mut wire).unwrap();

        let (heard, on_the_air) = FrameInfo::parse(&wire).unwrap();
        assert_ne!(on_the_air, b"hello");
        assert_eq!(open(&key(), &wire), Ok((heard, b"hello".to_vec())));
    }

    #[test]
    fn a_change_to_anything_the_mic_covers_or_another_key_is_refused() {
        // Octet 15 of the first frame is its key index, which only
        // chooses the key: the specification leaves it out of what the
        // MIC covers, as it leaves out the relay address.
        for (security, uncovered) in [
            (
                Security::authenticated(KeyId::Index(3), 42, MicLen::Octets4),
                Some(15),
            ),
            (encrypted(), None),
        ] {
            let mut wire = unsealed(security);
            seal(&key(), &mut wire).unwrap();
            for at in (0..wire.len()).filter(|at| Some(*at) != uncovered) {
                let mut altered = wire.clone();
                altered[at] ^= 0x01;
                assert!(
                    matches!(open(&key(), &altered), Err(Error::Forged | Error::Frame(_))),
                    "octet {at} changed and the frame still opens"
                );
            }
            assert_eq!(
                open(&Key::new(*b"another sixteen!"), &wire),
                Err(Error::Forged)
            );
        }
    }

    #[test]
    fn the_relay_address_is_not_covered_as_the_specification_has_it() {
        let mut wire = FrameInfo::data(
            addr("N6DRC"),
            addr("N6NFI"),
            Some((addr("VK3XX"), Direction::Inbound)),
        )
        .with_security(Some(Security::authenticated(
            KeyId::Pair,
            1,
            MicLen::Octets8,
        )))
        .to_vec(b"via");
        seal(&key(), &mut wire).unwrap();
        let relay = 10..14;
        wire[relay].copy_from_slice(addr("W1AW").as_bytes());
        assert!(open(&key(), &wire).is_ok());
    }

    #[test]
    fn an_address_sent_longer_than_it_needs_opens_as_it_was_sealed() {
        let mut wire = std::vec![
            0x17, 0x80, // data; 4-octet destination, 8-octet source; S
            0x5C, 0xAC, 0x70, 0xF8, // N6DRC
            0x5C, 0xB6, 0x26, 0xE8, 0x00, 0x00, 0x00, 0x00, // N6NFI, padded
            0x20, // SCF: 8-octet MIC, key by addresses
            0x00, 0x00, 0x00, 0x01, // FCNT
            b'p',
        ];
        wire.extend([0; 8]);
        seal(&key(), &mut wire).unwrap();
        let (heard, payload) = open(&key(), &wire).unwrap();
        assert_eq!((heard.src(), payload), (addr("N6NFI"), b"p".to_vec()));
    }

    #[test]
    fn an_unsecured_frame_is_neither_sealed_nor_opened() {
        let mut wire = FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).to_vec(b"plain");
        assert_eq!(seal(&key(), &mut wire), Err(Error::NotSecured));
        assert_eq!(open(&key(), &wire), Err(Error::NotSecured));
    }
}
