// SPDX-License-Identifier: ISC

use super::*;
use crate::arngll::{Direction, KeyId, MicLen, Security};
use urf::arngll::testing::ham;

fn key() -> Key {
    Key::new(*b"a key of sixteen")
}

/// A frame from N6NFI to N6DRC saying "hello", secured as
/// `security` says, encoded and not yet sealed.
fn unsealed(security: Security) -> Vec<u8> {
    FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).with_security(Some(security)).to_vec(b"hello")
}

fn encrypted() -> Security {
    Security { encrypted: true, ..Security::authenticated(KeyId::Pair, 7, MicLen::Octets12) }
}

#[test]
fn a_frame_sealed_for_authentication_opens_to_what_was_sealed() {
    let mut wire = unsealed(Security::authenticated(KeyId::Index(3), 42, MicLen::Octets8));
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
        (Security::authenticated(KeyId::Index(3), 42, MicLen::Octets4), Some(15)),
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
        assert_eq!(open(&Key::new(*b"another sixteen!"), &wire), Err(Error::Forged));
    }
}

#[test]
fn the_relay_address_is_not_covered_as_the_specification_has_it() {
    let mut wire =
        FrameInfo::data(ham("N6DRC"), ham("N6NFI"), Some((ham("VK3XX"), Direction::Inbound)))
            .with_security(Some(Security::authenticated(KeyId::Pair, 1, MicLen::Octets8)))
            .to_vec(b"via");
    seal(&key(), &mut wire).unwrap();
    let relay = 10..14;
    wire[relay].copy_from_slice(ham("W1AW").as_bytes());
    assert!(open(&key(), &wire).is_ok());
}

#[test]
fn a_frame_that_a_relay_has_sent_on_opens_as_its_source_sealed_it() {
    for security in [Security::authenticated(KeyId::Pair, 1, MicLen::Octets8), encrypted()] {
        let through = |direction| {
            FrameInfo::data(ham("N6DRC"), ham("N6NFI"), Some((ham("VK3XX"), direction)))
                .with_security(Some(security))
                .to_vec(b"via")
        };
        let mut wire = through(Direction::Inbound);
        seal(&key(), &mut wire).unwrap();
        let onward = crate::arngll::relay::sent_on(&wire);
        let mut sealed_onward = through(Direction::Outbound);
        seal(&key(), &mut sealed_onward).unwrap();
        assert_eq!(onward, sealed_onward);
        for wire in [wire, onward] {
            assert_eq!(open(&key(), &wire).unwrap().1, b"via");
        }
    }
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
    assert_eq!((heard.src(), payload), (ham("N6NFI"), b"p".to_vec()));
}

#[test]
fn an_unsecured_frame_is_neither_sealed_nor_opened() {
    let mut wire = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).to_vec(b"plain");
    assert_eq!(seal(&key(), &mut wire), Err(Error::NotSecured));
    assert_eq!(open(&key(), &wire), Err(Error::NotSecured));
}

/// A key's debug form names it without its octets.
#[test]
fn a_key_prints_without_its_octets() {
    assert_eq!(format!("{:?}", key()), "Key(..)");
}

#[test]
fn a_sixteen_octet_mic_seals_and_opens() {
    let mut wire = unsealed(Security::authenticated(KeyId::Pair, 9, MicLen::Octets16));
    seal(&key(), &mut wire).unwrap();
    let (heard, _) = FrameInfo::parse(&wire).unwrap();
    assert_eq!(heard.security().unwrap().mic.len(), MicLen::Octets16);
    assert_eq!(open(&key(), &wire), Ok((heard, b"hello".to_vec())));
}

#[test]
fn a_payload_of_a_gibibyte_is_too_long_to_seal() {
    let head = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None)
        .with_security(Some(encrypted()))
        .to_vec(b"");
    let mut wire = std::vec![0; head.len() + (1 << 30)];
    wire[..head.len() - 12].copy_from_slice(&head[..head.len() - 12]);
    assert_eq!(seal(&key(), &mut wire), Err(Error::TooLong(1_073_741_851)));
}
