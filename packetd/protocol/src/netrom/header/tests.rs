// SPDX-License-Identifier: ISC

use super::*;

fn make_node_addr(call: &str, ssid: u8) -> [u8; 7] {
    let id = station::Id::try_from(
        if ssid == 0 {
            call.to_string()
        } else {
            format!("{call}-{ssid}")
        }
        .as_str(),
    )
    .unwrap();
    let na = NodeAddress { id };
    na.encode()
}

#[test]
fn node_address_roundtrip() {
    let bytes = make_node_addr("NJ7P", 7);
    let na = NodeAddress::parse(&bytes).unwrap();
    assert_eq!(na.id, station::Id::try_from("NJ7P-7").unwrap());
    assert_eq!(na.encode(), bytes);
}

#[test]
fn node_address_ignores_extension_bit() {
    // Set extension bit (bit 0 of SSID byte) to 1.
    // In AX.25 this would mean "last address" — in NET/ROM it's meaningless.
    let mut bytes = make_node_addr("NJ7P", 0);
    bytes[6] |= 0x01; // Set extension bit.
    let na = NodeAddress::parse(&bytes).unwrap();
    assert_eq!(na.id, station::Id::try_from("NJ7P").unwrap());
}

#[test]
fn network_header_roundtrip() {
    let origin = NodeAddress {
        id: station::Id::try_from("NJ7P").unwrap(),
    };
    let destination = NodeAddress {
        id: station::Id::try_from("N7LEM-2").unwrap(),
    };
    let hdr = NetworkHeader {
        origin,
        destination,
        ttl: 7,
    };
    let bytes = hdr.encode();
    assert_eq!(bytes.len(), 15);
    let parsed = NetworkHeader::parse(&bytes).unwrap();
    assert_eq!(parsed, hdr);
}

#[test]
fn network_header_too_short() {
    assert!(NetworkHeader::parse(&[0; 10]).is_err());
}

#[test]
fn transport_header_connect_request() {
    let hdr = TransportHeader {
        circuit_index: 1,
        circuit_id: 42,
        tx_seq: 0,
        rx_seq: 0,
        opcode: Opcode::ConnectRequest,
        more_follows: false,
        nak: false,
        choke: false,
    };
    let bytes = hdr.encode();
    assert_eq!(bytes, [1, 42, 0, 0, 0x01]);
    let parsed = TransportHeader::parse(&bytes).unwrap();
    assert_eq!(parsed, hdr);
}

#[test]
fn transport_header_info_with_flags() {
    let hdr = TransportHeader {
        circuit_index: 3,
        circuit_id: 5,
        tx_seq: 10,
        rx_seq: 8,
        opcode: Opcode::Information,
        more_follows: true,
        nak: false,
        choke: false,
    };
    let bytes = hdr.encode();
    // Opcode byte: 0x05 | (1 << 5) = 0x25.
    assert_eq!(bytes[4], 0x25);
    let parsed = TransportHeader::parse(&bytes).unwrap();
    assert_eq!(parsed, hdr);
}

#[test]
fn transport_header_connect_ack_choke_is_refused() {
    let hdr = TransportHeader {
        circuit_index: 1,
        circuit_id: 2,
        tx_seq: 3, // Remote circuit index in connect-ack.
        rx_seq: 4, // Remote circuit ID in connect-ack.
        opcode: Opcode::ConnectAck,
        more_follows: false,
        nak: false,
        choke: true,
    };
    assert!(hdr.is_connection_refused());

    // Choke on info-ack is NOT connection refused.
    let info_ack = TransportHeader {
        opcode: Opcode::InformationAck,
        choke: true,
        ..hdr
    };
    assert!(!info_ack.is_connection_refused());
}

#[test]
fn transport_header_unknown_opcode() {
    let bytes = [0, 0, 0, 0, 0x09]; // Opcode 9 doesn't exist.
    assert_eq!(
        TransportHeader::parse(&bytes),
        Err(Error::UnknownOpcode(0x09))
    );
}

#[test]
fn transport_header_roundtrip_all_opcodes() {
    for opcode in [
        Opcode::Datagram,
        Opcode::ConnectRequest,
        Opcode::ConnectAck,
        Opcode::DisconnectRequest,
        Opcode::DisconnectAck,
        Opcode::Information,
        Opcode::InformationAck,
        Opcode::Reset,
    ] {
        let hdr = TransportHeader {
            circuit_index: 0,
            circuit_id: 0,
            tx_seq: 0,
            rx_seq: 0,
            opcode,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let parsed = TransportHeader::parse(&hdr.encode()).unwrap();
        assert_eq!(parsed.opcode, opcode);
    }
}

// --- Display impls ---

#[test]
fn error_display_too_short() {
    let e = Error::TooShort(3);
    assert_eq!(e.to_string(), "NET/ROM header too short: 3 bytes");
}

#[test]
fn error_display_address() {
    let e = Error::Address(station::DecodeError::Callsign(
        crate::callsign::Error::Empty,
    ));
    assert_eq!(
        e.to_string(),
        "NET/ROM address error: invalid callsign in wire bytes: callsign must not be empty"
    );
}

#[test]
fn error_display_unknown_opcode() {
    let e = Error::UnknownOpcode(0x0A);
    assert_eq!(e.to_string(), "unknown NET/ROM opcode: 0x0A");
}

#[test]
fn error_source_address_is_some() {
    use std::error::Error as StdError;
    let e = Error::Address(station::DecodeError::Callsign(
        crate::callsign::Error::Empty,
    ));
    assert!(e.source().is_some());
}

#[test]
fn error_source_too_short_is_none() {
    use std::error::Error as StdError;
    let e = Error::TooShort(0);
    assert!(e.source().is_none());
}

#[test]
fn error_source_unknown_opcode_is_none() {
    use std::error::Error as StdError;
    let e = Error::UnknownOpcode(0x00);
    assert!(e.source().is_none());
}

// --- NodeAddress Display ---

#[test]
fn node_address_display() {
    let na = NodeAddress {
        id: station::Id::try_from("NJ7P-7").unwrap(),
    };
    // NodeAddress Display delegates to station::Id Display.
    assert_eq!(na.to_string(), "NJ7P-7");
}

#[test]
fn node_address_display_no_ssid() {
    let na = NodeAddress {
        id: station::Id::try_from("NJ7P").unwrap(),
    };
    assert_eq!(na.to_string(), "NJ7P");
}

// --- NodeAddress::id accessor ---

#[test]
fn node_address_id_accessor() {
    let expected = station::Id::try_from("N7LEM-2").unwrap();
    let na = NodeAddress { id: expected };
    assert_eq!(na.id(), expected);
}

// --- NodeAddress decode errors ---

#[test]
fn node_address_invalid_char() {
    // Byte with odd value in first position: 0x01 >> 1 = 0x00 (NUL), invalid.
    let bytes: [u8; 7] = [0x01, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
    let result = NodeAddress::parse(&bytes);
    assert!(matches!(
        result,
        Err(station::DecodeError::InvalidChar { .. })
    ));
}

#[test]
fn node_address_empty_callsign() {
    // All spaces shifted: 0x40 = ' ' << 1.
    let bytes: [u8; 7] = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
    let result = NodeAddress::parse(&bytes);
    assert_eq!(
        result,
        Err(station::DecodeError::Callsign(
            crate::callsign::Error::Empty
        ))
    );
}

// --- TransportHeader error paths ---

#[test]
fn transport_header_too_short() {
    let bytes = [0, 0, 0]; // Only 3 bytes, need 5.
    assert_eq!(TransportHeader::parse(&bytes), Err(Error::TooShort(3)));
}

#[test]
fn opcode_zero_is_a_datagram_and_its_index_and_id_name_the_family() {
    let l3rtt = TransportHeader::parse(&[0, 0, 0x12, 0x34, 0x00]).unwrap();
    assert_eq!(l3rtt.opcode(), Opcode::Datagram);
    assert_eq!(l3rtt.family(), Some(Family::L3RTT));
    assert_eq!((l3rtt.tx_seq(), l3rtt.rx_seq()), (0x12, 0x34));

    let nrr = TransportHeader::parse(&[0x00, 0x01, 0, 0, 0x00]).unwrap();
    assert_eq!(nrr.family(), Some(Family::NRR));
    let ip = TransportHeader::parse(&[0x0C, 0x0C, 0, 0, 0x00]).unwrap();
    assert_eq!(ip.family(), Some(Family::IP));
    assert_eq!(
        TransportHeader::parse(&[0x07, 0x09, 0, 0, 0x00])
            .unwrap()
            .family(),
        Some(Family {
            family: 0x07,
            id: 0x09
        })
    );

    // A circuit's header has no family.
    let info = TransportHeader::new(0x07, 0x09, 0, 0, Opcode::Information);
    assert_eq!(info.family(), None);
}

#[test]
fn a_datagram_header_roundtrips_and_names_its_family() {
    for family in [Family::L3RTT, Family::NRR, Family::IP] {
        let hdr = TransportHeader::datagram(family, 0xAB, 0xCD);
        let bytes = hdr.encode();
        assert_eq!(bytes, [family.family, family.id, 0xAB, 0xCD, 0x00]);
        assert_eq!(TransportHeader::parse(&bytes).unwrap(), hdr);
    }
    assert_eq!(Family::NRR.to_string(), "NRR");
    assert_eq!(
        Family {
            family: 0x07,
            id: 0x09
        }
        .to_string(),
        "family 0x07 id 0x09"
    );
}

#[test]
fn connect_request_and_ack_info_roundtrip() {
    let request = ConnectRequestInfo {
        window: 4,
        user: station::Id::try_from("N7LEM-5").unwrap(),
        node: station::Id::try_from("N7LEM").unwrap(),
        t1: None,
    };
    let bytes = request.encode();
    assert_eq!(bytes[0], 4);
    assert_eq!(ConnectRequestInfo::parse(&bytes).unwrap(), request);
    assert_eq!(
        ConnectRequestInfo::parse(&bytes[..14]),
        Err(Error::TooShort(14))
    );

    let ack = ConnectAckInfo { window: 3 };
    assert_eq!(ack.encode(), [3]);
    assert_eq!(ConnectAckInfo::parse(&ack.encode()).unwrap(), ack);
    assert_eq!(ConnectAckInfo::parse(&[]), Err(Error::TooShort(0)));
}

#[test]
fn transport_header_opcode_seven_is_a_reset() {
    let bytes = [1, 2, 1, 2, 0x07];
    assert_eq!(
        TransportHeader::parse(&bytes),
        Ok(TransportHeader::new(1, 2, 1, 2, Opcode::Reset))
    );
}

// --- TransportHeader flag encoding ---

#[test]
fn transport_header_encode_all_flags() {
    let hdr = TransportHeader {
        circuit_index: 0xFF,
        circuit_id: 0xAA,
        tx_seq: 0x55,
        rx_seq: 0x33,
        opcode: Opcode::Information,
        more_follows: true,
        nak: true,
        choke: true,
    };
    let bytes = hdr.encode();
    assert_eq!(bytes[0], 0xFF);
    assert_eq!(bytes[1], 0xAA);
    assert_eq!(bytes[2], 0x55);
    assert_eq!(bytes[3], 0x33);
    // Opcode byte: 0x05 | (1<<5) | (1<<6) | (1<<7) = 0x05 | 0x20 | 0x40 | 0x80 = 0xE5
    assert_eq!(bytes[4], 0xE5);
    let parsed = TransportHeader::parse(&bytes).unwrap();
    assert_eq!(parsed, hdr);
}

#[test]
fn transport_header_nak_flag_roundtrip() {
    let hdr = TransportHeader {
        circuit_index: 1,
        circuit_id: 2,
        tx_seq: 3,
        rx_seq: 4,
        opcode: Opcode::InformationAck,
        more_follows: false,
        nak: true,
        choke: false,
    };
    let bytes = hdr.encode();
    // Opcode byte: 0x06 | (1<<6) = 0x46
    assert_eq!(bytes[4], 0x46);
    let parsed = TransportHeader::parse(&bytes).unwrap();
    assert_eq!(parsed, hdr);
}

// --- TransportHeader::is_connection_refused ---

#[test]
fn is_connection_refused_false_without_choke() {
    let hdr = TransportHeader {
        circuit_index: 0,
        circuit_id: 0,
        tx_seq: 0,
        rx_seq: 0,
        opcode: Opcode::ConnectAck,
        more_follows: false,
        nak: false,
        choke: false,
    };
    assert!(!hdr.is_connection_refused());
}

#[test]
fn is_connection_refused_false_for_disconnect_req() {
    let hdr = TransportHeader {
        circuit_index: 0,
        circuit_id: 0,
        tx_seq: 0,
        rx_seq: 0,
        opcode: Opcode::DisconnectRequest,
        more_follows: false,
        nak: false,
        choke: true,
    };
    assert!(!hdr.is_connection_refused());
}

// --- NetworkHeader encode roundtrip with specific TTL ---

#[test]
fn network_header_encode_preserves_ttl() {
    let origin = NodeAddress {
        id: station::Id::try_from("NJ7P").unwrap(),
    };
    let destination = NodeAddress {
        id: station::Id::try_from("N7LEM").unwrap(),
    };
    let hdr = NetworkHeader {
        origin,
        destination,
        ttl: 255,
    };
    let bytes = hdr.encode();
    assert_eq!(bytes[14], 255);
    let parsed = NetworkHeader::parse(&bytes).unwrap();
    assert_eq!(parsed.ttl, 255);
}

// --- NetworkHeader parse with bad address ---

#[test]
fn network_header_bad_origin_address() {
    let mut bytes = [0u8; 15];
    // Origin: all-space callsign (empty).
    bytes[0..7].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60]);
    // Destination: valid NJ7P.
    let dest = NodeAddress {
        id: station::Id::try_from("NJ7P").unwrap(),
    };
    bytes[7..14].copy_from_slice(&dest.encode());
    bytes[14] = 7;
    let result = NetworkHeader::parse(&bytes);
    assert!(matches!(
        result,
        Err(Error::Address(station::DecodeError::Callsign(
            crate::callsign::Error::Empty
        )))
    ));
}

#[test]
fn network_header_bad_destination_address() {
    let mut bytes = [0u8; 15];
    // Origin: valid NJ7P.
    let orig = NodeAddress {
        id: station::Id::try_from("NJ7P").unwrap(),
    };
    bytes[0..7].copy_from_slice(&orig.encode());
    // Destination: all-space callsign (empty).
    bytes[7..14].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60]);
    bytes[14] = 7;
    let result = NetworkHeader::parse(&bytes);
    assert!(matches!(
        result,
        Err(Error::Address(station::DecodeError::Callsign(
            crate::callsign::Error::Empty
        )))
    ));
}

// --- Transport header opcode high bits masked ---

#[test]
fn transport_header_opcode_ignores_high_bits() {
    // High nibble of opcode byte is flags; low nibble is opcode.
    // 0xE1 = choke(1) | nak(1) | more(1) | ConnectRequest(0x01).
    let bytes = [10, 20, 30, 40, 0xE1];
    let hdr = TransportHeader::parse(&bytes).unwrap();
    assert_eq!(hdr.opcode, Opcode::ConnectRequest);
    assert!(hdr.more_follows);
    assert!(hdr.nak);
    assert!(hdr.choke);
}

// --- a service asked for by number ---

#[test]
fn service_by_number_is_named_not_parsed() {
    // LinBPQ's CREQX: opcode 8, the service number in the
    // sequence bytes — RX seq high, TX seq low.
    let bytes = [0x01, 0x02, 87, 0x00, 0x08];
    assert_eq!(
        TransportHeader::parse(&bytes),
        Err(Error::ServiceByNumber { service: 87 })
    );
    assert_eq!(
        Error::ServiceByNumber { service: 87 }.to_string(),
        "service 87 asked for by number (LinBPQ's CREQX); \
         this station addresses a service by callsign"
    );
}

#[test]
fn service_by_number_reads_both_sequence_bytes() {
    let bytes = [0x01, 0x02, 0x34, 0x12, 0x08];
    assert_eq!(
        TransportHeader::parse(&bytes),
        Err(Error::ServiceByNumber { service: 0x1234 })
    );
}

#[test]
fn service_by_number_ignores_the_flag_bits() {
    let bytes = [0x01, 0x02, 5, 0x00, 0x08 | 0x80];
    assert_eq!(
        TransportHeader::parse(&bytes),
        Err(Error::ServiceByNumber { service: 5 })
    );
}

#[test]
fn a_network_header_says_how_long_the_short_input_was_and_where_a_bad_byte_lies() {
    let n7lem = NodeAddress::from(station::Id::try_from("N7LEM").unwrap());
    let mut bytes = [n7lem.encode(), n7lem.encode()].concat();
    bytes.push(7);
    assert_eq!(NetworkHeader::parse(&bytes[..10]), Err(Error::TooShort(10)));
    bytes[7 + 2] = 0x01;
    assert_eq!(
        NetworkHeader::parse(&bytes),
        Err(Error::Address(station::DecodeError::InvalidChar {
            byte_index: 2,
            raw: 0x01
        }))
    );
}

/// LinBPQ puts its circuit T1 after a connect request's fifteen
/// bytes, whole seconds in two octets, low first, with 0x40 of the
/// second its compression flag (L4Code.c:509-514); Linux reads and
/// writes the same two octets (af_netrom.c:1008, nr_subr.c:174).
#[test]
fn a_bpq_connect_request_holds_its_t1_after_the_fifteen_bytes() {
    let plain = ConnectRequestInfo {
        window: 4,
        user: station::Id::try_from("N7LEM-5").unwrap(),
        node: station::Id::try_from("N7LEM").unwrap(),
        t1: None,
    };
    let bpq = ConnectRequestInfo {
        t1: Some(CircuitT1::new(300).unwrap()),
        ..plain
    };
    let mut bytes = plain.encode();
    assert_eq!(bytes.len(), 15);
    bytes.extend_from_slice(&[0x2C, 0x41]);
    assert_eq!(ConnectRequestInfo::parse(&bytes), Ok(bpq));
    bytes[16] = 0x01;
    assert_eq!(bpq.encode(), bytes);
    assert_eq!(CircuitT1::new(4096), None);
    assert_eq!(
        CircuitT1::new(300).unwrap().duration(),
        std::time::Duration::from_secs(300)
    );
}

#[test]
fn a_family_shows_its_name_or_its_numbers() {
    assert_eq!(Family::L3RTT.to_string(), "L3RTT");
    assert_eq!(Family::NRR.to_string(), "NRR");
    assert_eq!(Family::IP.to_string(), "IP");
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    assert_eq!(
        <Error as ParserError<Input<'_>>>::into_inner(Error::TooShort(3)),
        Ok(Error::TooShort(3))
    );
}
