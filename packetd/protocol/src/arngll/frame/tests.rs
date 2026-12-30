// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

impl Mic {
    /// The MIC `octets` are, when there are 4, 8, 12 or 16 of them.
    pub(crate) fn from_octets(octets: &[u8]) -> Option<Self> {
        let len = match octets.len() {
            4 => MicLen::Octets4,
            8 => MicLen::Octets8,
            12 => MicLen::Octets12,
            16 => MicLen::Octets16,
            _ => return None,
        };
        let mut mic = Self::unsealed(len);
        mic.octets[..octets.len()].copy_from_slice(octets);
        Some(mic)
    }
}

#[test]
fn roundtrip_data_frame() {
    let frame = FrameInfo::data(ham("X1X"), ham("HUXLEY"), None);
    let payload = b"Payload";
    let bytes = frame.to_vec(payload);
    let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert_eq!(decoded_payload, payload);
}

#[test]
fn roundtrip_ack_frame() {
    let frame = FrameInfo {
        frame_type: FrameType::Ack,
        src: ham("HUXLEY"),
        ack_crc: 0xBEEF,
        ..FrameInfo::EMPTY
    };
    let bytes = frame.to_vec(&[]);
    let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert!(decoded_payload.is_empty());
}

#[test]
fn parse_beacon_spec_vector() {
    let bytes = [
        0x05, 0x40, 0x13, 0x37, 0x5C, 0xAC, 0x70, 0xF8, 0x5C, 0xB6, 0x26, 0xE8, 0x06, 0x28, 0x39,
        0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C,
    ];
    let (frame, payload) = FrameInfo::parse(&bytes).unwrap();

    assert_eq!(frame.frame_type(), FrameType::Beacon);
    assert_eq!(frame.network_id(), Some(NetworkId(0x1337)));
    assert_eq!(frame.dst(), ham("N6DRC"));
    assert_eq!(frame.src(), ham("N6NFI"));
    assert!(!frame.ack_requested());
    assert_eq!(frame.relay(), None);
    assert_eq!(
        payload,
        &[0x06, 0x28, 0x39, 0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C]
    );
}

#[test]
fn roundtrip_beacon_with_netid() {
    let frame = FrameInfo {
        frame_type: FrameType::Beacon,
        network_id: Some(NetworkId(0x1337)),
        dst: ham("N6DRC"),
        src: ham("N6NFI"),
        ..FrameInfo::EMPTY
    };
    let payload =
        &[0x06, 0x28, 0x39, 0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C];
    let bytes = frame.to_vec(payload);
    let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert_eq!(decoded_payload, payload);
}

#[test]
fn roundtrip_data_with_relay() {
    let frame =
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("VK3XX"), Direction::Inbound)));
    let payload = b"Hello";
    let bytes = frame.to_vec(payload);
    let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert_eq!(decoded_payload, payload);
}

#[test]
fn roundtrip_data_ack_requested_from_relay() {
    let frame = FrameInfo {
        frame_type: FrameType::Data,
        ack_requested: true,
        dst: ham("X1X"),
        src: ham("HUXLEY"),
        relay: Some((ham("N6DRC"), Direction::Outbound)),
        ..FrameInfo::EMPTY
    };
    let payload = b"test";
    let bytes = frame.to_vec(payload);
    let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded, frame);
    assert!(decoded.ack_requested());
    assert_eq!(decoded_payload, payload);
}

#[test]
fn the_builders_set_type_network_and_ack_request() {
    let frame = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None)
        .as_type(FrameType::Beacon)
        .with_network_id(Some(NetworkId::new(0x1337)))
        .with_ack_requested(true);
    assert_eq!(
        frame.to_vec(b""),
        [0x05, 0x60, 0x13, 0x37, 0x5C, 0xAC, 0x70, 0xF8, 0x5C, 0xB6, 0x26, 0xE8]
    );
}

#[test]
fn a_six_octet_address_has_length_code_2() {
    let frame = FrameInfo::data(ham("N6DRC"), ham("KJ6QOH/P"), None);
    assert_eq!(frame.frame_type(), FrameType::Data);
    assert_eq!(
        frame.to_vec(b""),
        [0x16, 0x00, 0x5C, 0xAC, 0x70, 0xF8, 0x46, 0x71, 0x6C, 0xA0, 0xE9, 0xC0]
    );
}

#[test]
fn a_network_id_shows_as_four_hex_digits() {
    assert_eq!(format!("{:?}", NetworkId::new(0x00AB)), "[00AB]");
}

#[test]
fn a_network_id_is_displayed_as_the_decimal_number_a_configuration_writes() {
    assert_eq!(NetworkId::new(0x1337).to_string(), "4919");
}

#[test]
fn an_ack_names_the_checksum_it_answers() {
    let (frame, payload) = FrameInfo::parse(&[0x21, 0x5C, 0xB6, 0x26, 0xE8, 0xBE, 0xEF]).unwrap();
    assert_eq!(
        (frame.frame_type(), frame.src(), frame.ack_crc(), payload),
        (FrameType::Ack, ham("N6NFI"), 0xBEEF, &[][..])
    );
}

#[test]
fn parse_too_short() {
    assert_eq!(FrameInfo::parse(&[0x05]), Err(Error::TooShort(1)));
}

#[test]
fn parse_bad_version() {
    // Version 2 (bits 7-6 = 0b10) is unsupported.
    let bytes = [0x80, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::UnsupportedVersion(2)));
}

// --- Secured frames ---

/// A data frame from N6NFI to N6DRC with "hi" in it, secured with
/// key index 7, counter 0x01020304 and an 8-octet MIC of 0xAA.
fn secured() -> (FrameInfo, Vec<u8>) {
    let mic = Mic::from_octets(&[0xAA; 8]).unwrap();
    let frame = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).with_security(Some(Security {
        encrypted: false,
        key: KeyId::Index(7),
        counter: 0x0102_0304,
        mic,
    }));
    let mut wire = std::vec![
        0x15, 0x80, // FCF: data, 4-octet addresses; S
        0x5C, 0xAC, 0x70, 0xF8, // N6DRC
        0x5C, 0xB6, 0x26, 0xE8, // N6NFI
        0x28, // SCF: not encrypted, 8-octet MIC, key by index
        0x01, 0x02, 0x03, 0x04, // FCNT
        0x07, // KID
        b'h', b'i',
    ];
    wire.extend([0xAA; 8]);
    (frame, wire)
}

#[test]
fn a_secured_frame_is_written_with_its_security_header_and_mic() {
    let (frame, wire) = secured();
    assert_eq!(frame.to_vec(b"hi"), wire);
}

#[test]
fn a_secured_frame_reads_back_as_it_was_written() {
    let (frame, wire) = secured();
    let (read, payload) = FrameInfo::parse(&wire).unwrap();
    assert_eq!((read, payload), (frame, &b"hi"[..]));
}

#[test]
fn a_secured_frame_names_its_key_counter_and_mic_length() {
    let (_, wire) = secured();
    let (read, _) = FrameInfo::parse(&wire).unwrap();
    let security = read.security().unwrap();
    assert_eq!(
        (security.key(), security.counter(), security.mic_len()),
        (KeyId::Index(7), 0x0102_0304, MicLen::Octets8)
    );
}

#[test]
fn a_key_named_by_addresses_has_no_key_index_on_the_wire() {
    let frame = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).with_security(Some(Security {
        encrypted: true,
        key: KeyId::Pair,
        counter: 9,
        mic: Mic::from_octets(&[0x11; 4]).unwrap(),
    }));
    let wire = frame.to_vec(b"x");
    assert_eq!(
        &wire[10..],
        &[0x80, 0x00, 0x00, 0x00, 0x09, b'x', 0x11, 0x11, 0x11, 0x11],
        "SCF: encrypted, 4-octet MIC, key by addresses; FCNT; payload; MIC"
    );
    assert_eq!(FrameInfo::parse(&wire).unwrap(), (frame, &b"x"[..]));
}

#[test]
fn the_parser_says_where_a_secured_frames_parts_lie() {
    let frame = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).with_security(Some(Security {
        encrypted: true,
        key: KeyId::Pair,
        counter: 9,
        mic: Mic::from_octets(&[0x11; 4]).unwrap(),
    }));
    let wire = frame.to_vec(b"x");
    let (parsed, spans) = FrameInfo::parse_spanned(&wire).unwrap();
    assert_eq!(parsed, frame);
    assert_eq!(
        spans,
        Some(Spans {
            head: 0..10,
            src: 6..10,
            scf: 10,
            counter: 11..15,
            payload: 15..16,
            mic: 16..20,
        })
    );
    let plain = FrameInfo::data(ham("N6DRC"), ham("N6NFI"), None).to_vec(b"x");
    assert_eq!(FrameInfo::parse_spanned(&plain).unwrap().1, None);
}

#[test]
fn a_reserved_key_mode_or_a_mic_longer_than_the_frame_is_refused() {
    let (_, mut wire) = secured();
    wire[10] = 0x30; // KIM 2
    assert_eq!(FrameInfo::parse(&wire), Err(Error::ReservedKeyMode(2)));
    let (_, wire) = secured();
    assert_eq!(FrameInfo::parse(&wire[..20]), Err(Error::TooShort(20)));
}

// --- Truncated field paths ---

#[test]
fn parse_truncated_lsb() {
    // Data frame MSB only (1 byte) — no LSB available.
    // MSB: ver=0, type=Data(1), dst_len=00(2 bytes), src_len=00(2 bytes).
    let bytes = [0x10];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(1)));
}

#[test]
fn parse_truncated_network_id() {
    // Data frame with netid flag set but no netid bytes.
    // MSB: ver=0, type=Data, dst=2, src=2.
    // LSB: netid=1, no security, no ack, no relay.
    let bytes = [0x10, 0x40];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(2)));
}

#[test]
fn parse_truncated_dst_address() {
    // Data frame with enough for FCF but not enough for dst address.
    // MSB: ver=0, type=Data, dst_len=00(2 bytes), src_len=00(2 bytes).
    // LSB: no flags.
    let bytes = [0x10, 0x00];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(2)));
}

#[test]
fn parse_truncated_src_address() {
    // Data frame with dst present but src truncated.
    // MSB: ver=0, type=Data, dst_len=00(2 bytes), src_len=01(4 bytes).
    // LSB: no flags.
    // Need: 2 FCF + 2 dst + 4 src = 8; provide only 5.
    let bytes = [0x11, 0x00, 0xFF, 0xFF, 0xFF];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(5)));
}

#[test]
fn parse_truncated_relay_address() {
    // Data frame with relay flag set but relay bytes truncated.
    let frame =
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("VK3XX"), Direction::Inbound)));
    let bytes = frame.to_vec(b"");
    // Chop off the relay address bytes.
    let relay_start = bytes.len() - ham("VK3XX").len();
    let truncated = &bytes[..relay_start];
    assert_eq!(FrameInfo::parse(truncated), Err(Error::TooShort(truncated.len())));
}

#[test]
fn parse_truncated_ack_crc() {
    // Ack frame with truncated CRC.
    // MSB: ver=0, type=Ack(2), dst_len=00, src_len=00(2 bytes).
    // No LSB for Ack. Need: 1 FCF + 2 src + 2 CRC = 5.
    // Provide only 3 (FCF + src, no CRC).
    let bytes = [0x20, 0xFF, 0xFF];
    assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(3)));
}

#[test]
fn roundtrip_relay_direction_toward() {
    // Inbound encodes direction bit = 0.
    let frame =
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("VK3XX"), Direction::Inbound)));
    let bytes = frame.to_vec(b"test");
    let (decoded, payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded.relay(), Some((ham("VK3XX"), Direction::Inbound)));
    assert_eq!(payload, b"test");
}

#[test]
fn roundtrip_relay_direction_from() {
    // Outbound encodes direction bit = 1.
    let frame =
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("N6DRC"), Direction::Outbound)));
    let bytes = frame.to_vec(b"relayed");
    let (decoded, payload) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded.relay(), Some((ham("N6DRC"), Direction::Outbound)));
    assert_eq!(payload, b"relayed");
}

#[test]
fn no_relay_means_no_direction() {
    let frame = FrameInfo::data(ham("X1X"), ham("HUXLEY"), None);
    assert_eq!(frame.relay(), None);
    let bytes = frame.to_vec(b"");
    let (decoded, _) = FrameInfo::parse(&bytes).unwrap();
    assert_eq!(decoded.relay(), None);
}

// --- parsing ---

#[test]
fn parse_data_frame() {
    let frame = FrameInfo::data(ham("X1X"), ham("HUXLEY"), None);
    let bytes = frame.to_vec(b"payload");
    assert_eq!(FrameInfo::parse(&bytes), Ok((frame, &b"payload"[..])));
}

#[test]
fn parse_data_with_relay() {
    let frame =
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((ham("VK3XX"), Direction::Inbound)));
    let bytes = frame.to_vec(b"test");
    assert_eq!(FrameInfo::parse(&bytes), Ok((frame, &b"test"[..])));
}

#[test]
fn a_header_cut_short_is_too_short() {
    assert_eq!(FrameInfo::parse(&[0x05]), Err(Error::TooShort(1)));
}

#[test]
fn a_header_of_an_unknown_version_is_refused() {
    // Version 2 (bits 7-6 = 0b10) → unsupported.
    assert_eq!(
        FrameInfo::parse(&[0x80, 0x00, 0x00, 0x00, 0x00]),
        Err(Error::UnsupportedVersion(2))
    );
}

// --- FCF bitfield layout verification ---

#[test]
fn fcf_msb_beacon_spec_vector() {
    // ARNGLL spec beacon: MSB = 0x05
    // version=0, type=Beacon(0), dst_len=1(4 bytes), src_len=1(4 bytes)
    let msb = FcfMsb::from_bits(0x05);
    assert_eq!(msb.version(), 0);
    assert_eq!(msb.frame_type(), 0); // Beacon
    assert_eq!(msb.dst_len(), AddrLen::from_bits(1));
    assert_eq!(msb.src_len(), AddrLen::from_bits(1));
}

#[test]
fn fcf_msb_roundtrip() {
    // Data frame (type=1), version=0, dst_len=0(2 bytes), src_len=1(4 bytes)
    let msb = FcfMsb::new()
        .with_version(0)
        .with_frame_type(1)
        .with_dst_len(AddrLen::from_bits(0))
        .with_src_len(AddrLen::from_bits(1));
    assert_eq!(msb.into_bits(), 0x11);

    // Verify against hand-computed: (0 << 6) | (1 << 4) | (0 << 2) | 1 = 0x11
}

#[test]
fn fcf_msb_all_fields_max() {
    // version=3, type=3, dst=3, src=3 → 0xFF
    let msb = FcfMsb::new()
        .with_version(3)
        .with_frame_type(3)
        .with_dst_len(AddrLen::from_bits(3))
        .with_src_len(AddrLen::from_bits(3));
    assert_eq!(msb.into_bits(), 0xFF);
}

#[test]
fn fcf_lsb_beacon_spec_vector() {
    // ARNGLL spec beacon: LSB = 0x40
    // netid=true, all others=false
    let lsb = FcfLsb::from_bits(0x40);
    assert!(!lsb.security());
    assert!(lsb.netid());
    assert!(!lsb.ack_requested());
    assert!(!lsb.relay());
    assert!(!lsb.direction());
    assert_eq!(lsb.relay_len(), AddrLen::from_bits(0));
}

#[test]
fn fcf_lsb_relay_inbound() {
    // relay=true, direction=false (Inbound), relay_len=0 → bit 4 set → 0x10
    let lsb = FcfLsb::new().with_relay(true).with_direction(false);
    assert_eq!(lsb.into_bits(), 0x10);
}

#[test]
fn fcf_lsb_relay_outbound() {
    // relay=true, direction=true (Outbound), relay_len=0 → bits 4,3 set → 0x18
    let lsb = FcfLsb::new().with_relay(true).with_direction(true);
    assert_eq!(lsb.into_bits(), 0x18);
}

#[test]
fn ack_encodes_dst_len_zero() {
    // Spec: "For ACK packets, the destination address length flag MUST
    // be set to zero."  Even if self.dst is non-empty, the MSB dst_len
    // must be 0.
    let frame = FrameInfo {
        frame_type: FrameType::Ack,
        dst: ham("N6DRC"), // non-empty dst — encoder must ignore it
        src: ham("N6NFI"),
        ack_crc: 0x1234,
        ..FrameInfo::EMPTY
    };
    let bytes = frame.to_vec(&[]);
    let msb = FcfMsb::from_bits(bytes[0]);
    assert_eq!(msb.dst_len(), AddrLen::from_bits(0), "Ack MSB dst_len must be 0");
}

#[test]
fn ack_spec_vector_fcf_msb() {
    // ARNGLL spec Ack example: MSB = 0x21
    // version=0, frame_type=2(Ack), dst_len=0, src_len=1(4 bytes)
    let frame = FrameInfo {
        frame_type: FrameType::Ack,
        src: ham("N6NFI"),
        ack_crc: 0xBEEF,
        ..FrameInfo::EMPTY
    };
    let bytes = frame.to_vec(&[]);
    assert_eq!(bytes[0], 0x21, "Ack MSB should match spec vector");
}

#[test]
fn reject_ack_with_octets_after_its_checksum() {
    let ack = FrameInfo {
        frame_type: FrameType::Ack,
        src: ham("N6NFI"),
        ack_crc: 0xBEEF,
        ..FrameInfo::EMPTY
    };
    assert!(FrameInfo::parse(&ack.to_vec(&[])).is_ok());
    assert_eq!(FrameInfo::parse(&ack.to_vec(b"hi")), Err(Error::AckWithPayload(2)));
}

#[test]
fn reject_ack_with_nonzero_dst_len() {
    // Spec: "a value other than zero being present in the destination
    // address length field MUST cause the entire packet to be ignored."
    //
    // Craft an Ack MSB with dst_len=1 (invalid per spec).
    let msb = FcfMsb::new()
        .with_version(0)
        .with_frame_type(FrameType::Ack.to_u8())
        .with_dst_len(AddrLen::from_bits(1)) // invalid for Ack
        .with_src_len(AddrLen::from_bits(1));
    let src_bytes = ham("N6NFI").as_bytes()[..4].to_vec();
    let mut bytes = vec![msb.into_bits()];
    bytes.extend_from_slice(&src_bytes);
    bytes.extend_from_slice(&0xBEEFu16.to_be_bytes());
    assert!(FrameInfo::parse(&bytes).is_err());
}

#[test]
fn fcf_lsb_all_flags() {
    // security + netid + ack + relay + dir + relay_len=3
    // = 0x80 | 0x40 | 0x20 | 0x10 | 0x08 | 0x03 = 0xFB (reserved bit 2 is 0)
    let lsb = FcfLsb::new()
        .with_security(true)
        .with_netid(true)
        .with_ack_requested(true)
        .with_relay(true)
        .with_direction(true)
        .with_relay_len(AddrLen::from_bits(3));
    assert_eq!(lsb.into_bits(), 0xFB);
}

#[test]
fn an_eight_octet_address_has_length_code_3() {
    let frame = FrameInfo::data(ham("N6DRC"), ham("KJ6QOH/P/MM"), None);
    assert_eq!(
        frame.to_vec(b""),
        [0x17, 0x00, 0x5C, 0xAC, 0x70, 0xF8, 0x46, 0x71, 0x6C, 0xA0, 0xE9, 0xE5, 0x53, 0x48]
    );
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(
        <Error as ParserError<Input<'_>>>::into_inner(Error::InvalidAddress),
        Ok(Error::InvalidAddress)
    );
}

#[test]
fn no_header_is_longer_than_the_longest() {
    let frame = FrameInfo::data(ham("N6DRC/ABCDEF"), ham("N6NFI/ABCDEF"), None)
        .with_network_id(Some(NetworkId::new(0x1337)));
    let relayed = FrameInfo { relay: Some((ham("KK4HEJ/ABCDE"), Direction::Inbound)), ..frame };
    assert_eq!(relayed.to_vec(&[]).len(), 28);
    assert_eq!(FrameInfo::longest_header(None), 28);

    let secured = relayed.with_security(Some(Security {
        encrypted: true,
        key: KeyId::Index(7),
        counter: 1,
        mic: Mic::from_octets(&[0xAA; 16]).unwrap(),
    }));
    assert_eq!(secured.to_vec(&[]).len(), 50);
    assert_eq!(FrameInfo::longest_header(Some(MicLen::Octets16)), 50);
    assert_eq!(FrameInfo::longest_header(Some(MicLen::Octets4)), 38);
}

#[test]
fn only_a_data_frame_leaves_network_zero_out_and_an_ack_names_no_network() {
    let on = |frame_type, network| {
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), None)
            .as_type(frame_type)
            .on_network(NetworkId::new(network))
            .network_id()
    };
    let named = |network| Some(NetworkId::new(network));
    assert_eq!(on(FrameType::Data, 0), None);
    assert_eq!(on(FrameType::Data, 0x1337), named(0x1337));
    assert_eq!(on(FrameType::Beacon, 0), named(0));
    assert_eq!(on(FrameType::Beacon, 0x1337), named(0x1337));
    assert_eq!(on(FrameType::MacCommand, 0), named(0));
    assert_eq!(on(FrameType::MacCommand, 0x1337), named(0x1337));
    assert_eq!(on(FrameType::Ack, 0x1337), None);
}

#[test]
fn a_frame_that_names_no_network_is_on_network_zero() {
    let frame = FrameInfo::data(ham("X1X"), ham("HUXLEY"), None);
    assert_eq!(frame.network(), NetworkId::new(0));
    assert_eq!(frame.on_network(NetworkId::new(7)).network(), NetworkId::new(7));
}
