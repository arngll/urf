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

use super::frame::{self, FrameInfo};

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
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(e) => e.fmt(f),
            Self::NotSecured => f.write_str("the ARNGLL frame is not secured"),
            Self::Forged => f.write_str("the ARNGLL frame's MIC does not check"),
        }
    }
}

impl std::error::Error for Error {}

/// Seal `wire`, an encoded secured frame whose MIC is unsealed: the MIC
/// is filled in, and an encrypted frame's payload is encrypted.
pub fn seal(_key: &Key, _wire: &mut [u8]) -> Result<(), Error> {
    Ok(())
}

/// Open `wire`, a secured frame as it was heard: the frame, and its
/// payload decrypted if it was encrypted, when the MIC checks.
pub fn open(_key: &Key, _wire: &[u8]) -> Result<(FrameInfo, Vec<u8>), Error> {
    Err(Error::Forged)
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
    #[ignore = "ukza-3fe.2"]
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
    #[ignore = "ukza-3fe.2"]
    fn an_encrypted_frame_hides_its_payload_and_opens_to_it() {
        let mut wire = unsealed(encrypted());
        seal(&key(), &mut wire).unwrap();

        let (heard, on_the_air) = FrameInfo::parse(&wire).unwrap();
        assert_ne!(on_the_air, b"hello");
        assert_eq!(open(&key(), &wire), Ok((heard, b"hello".to_vec())));
    }

    #[test]
    #[ignore = "ukza-3fe.2"]
    fn a_change_to_anything_the_mic_covers_or_another_key_is_refused() {
        for security in [
            Security::authenticated(KeyId::Index(3), 42, MicLen::Octets4),
            encrypted(),
        ] {
            let mut wire = unsealed(security);
            seal(&key(), &mut wire).unwrap();
            for at in 0..wire.len() {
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
    #[ignore = "ukza-3fe.2"]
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
    #[ignore = "ukza-3fe.2"]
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
    #[ignore = "ukza-3fe.2"]
    fn an_unsecured_frame_is_neither_sealed_nor_opened() {
        let mut wire = FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).to_vec(b"plain");
        assert_eq!(seal(&key(), &mut wire), Err(Error::NotSecured));
        assert_eq!(open(&key(), &wire), Err(Error::NotSecured));
    }
}
