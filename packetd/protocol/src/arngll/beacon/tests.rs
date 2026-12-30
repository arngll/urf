// SPDX-License-Identifier: ISC

use super::*;

#[test]
fn a_beacon_roundtrips_with_its_parameters_and_nonce() {
    let beacon = Beacon {
        protocol: 6,
        params: vec![
            Param::Caps(Caps::RELAY),
            Param::NetworkName(NetworkName::new("9AM-TALK").unwrap()),
            Param::Tsa(0x0123),
            Param::PhyMtu(PhyMtu::new(255).unwrap()),
            Param::Other { number: 300, value: vec![1, 2, 3] },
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
    let beacon = Beacon { protocol: 90, params: vec![], nonce: None };
    assert_eq!(beacon.encode(), vec![90]);
    assert_eq!(Beacon::parse(&[90]), Ok(beacon));
}

#[test]
fn a_zero_tsa_is_sent_with_no_value_bytes() {
    let beacon = Beacon { protocol: 1, params: vec![Param::Tsa(0)], nonce: None };
    assert_eq!(beacon.encode(), vec![0x01, 0x60]);
    assert_eq!(Beacon::parse(&[0x01, 0x60]), Ok(beacon));
}

#[test]
fn the_protocol_number_is_a_variable_integer_of_at_most_three_bytes() {
    let big = Beacon { protocol: MAX_PROTOCOL, params: vec![], nonce: None };
    assert_eq!(big.encode(), vec![0xFF, 0xFF, 0x7F]);
    assert_eq!(Beacon::parse(&[0xFF, 0xFF, 0x7F]), Ok(big));
    assert_eq!(Beacon::parse(&[0x80, 0x01]).map(|b| b.protocol), Ok(128));
    assert_eq!(Beacon::parse(&[0xFF, 0xFF, 0xFF, 0x01]), Err(Error::ProtocolTooLong));
    assert_eq!(Beacon::parse(&[0x80]), Err(Error::Truncated));
    assert_eq!(Beacon::parse(&[]), Err(Error::Truncated));
}

#[test]
fn a_defined_parameter_of_the_wrong_shape_is_kept_as_it_came() {
    // Caps with two bytes is not Caps.
    let bytes = [0x01, 0x22, 0xAA, 0xBB];
    assert_eq!(
        Beacon::parse(&bytes).unwrap().params,
        vec![Param::Other { number: 2, value: vec![0xAA, 0xBB] }]
    );
    // A PHY-MTU under 127 is not one the specification allows.
    let bytes = [0x01, 0x81, 0x10];
    assert_eq!(
        Beacon::parse(&bytes).unwrap().params,
        vec![Param::Other { number: 8, value: vec![0x10] }]
    );
    // A TSA is at most two bytes.
    let bytes = [0x01, 0x63, 0x01, 0x02, 0x03];
    assert_eq!(
        Beacon::parse(&bytes).unwrap().params,
        vec![Param::Other { number: 6, value: vec![0x01, 0x02, 0x03] }]
    );
    // A network name is at most 16 bytes; this one is 17.
    let bytes = [&[0x01, 0x4D, 0x04][..], b"ABCDEFGHIJKLMNOPQ"].concat();
    assert_eq!(
        Beacon::parse(&bytes).unwrap().params,
        vec![Param::Other { number: 4, value: b"ABCDEFGHIJKLMNOPQ".to_vec() }]
    );
}

#[test]
fn a_phy_mtu_is_at_least_127() {
    assert_eq!(PhyMtu::new(0), None);
    assert_eq!(PhyMtu::new(126), None);
    assert_eq!(PhyMtu::new(127).map(PhyMtu::get), Some(127));
    assert_eq!(PhyMtu::new(65_535).map(PhyMtu::get), Some(65_535));
}

#[test]
fn a_beacon_with_a_phy_mtu_under_127_is_read_without_one_and_keeps_its_other_parameters() {
    let params = |phy_mtu: u8| Beacon::parse(&[0x01, 0x21, 0x01, 0x61, phy_mtu]).unwrap().params;
    let relay = Param::Caps(Caps::RELAY);
    assert_eq!(params(126), [relay.clone(), Param::Other { number: 8, value: vec![126] }]);
    assert_eq!(params(127), [relay, Param::PhyMtu(PhyMtu::new(127).unwrap())]);
}

#[test]
fn a_beacon_that_ends_inside_a_parameter_or_with_a_bad_nonce_is_refused() {
    assert_eq!(Beacon::parse(&[0x01, 0x24, 0x41]), Err(Error::Truncated));
    assert_eq!(Beacon::parse(&[0x01, 0xF1, 0x00]), Err(Error::BadOption));
    assert_eq!(Beacon::parse(&[0x01, 0x00]), Err(Error::NonceLength(0)));
    assert_eq!(Beacon::parse(&[0x01, 0x00, 1, 2, 3, 4, 5, 6, 7, 8, 9]), Err(Error::NonceLength(9)));
}

#[test]
fn mac_commands_roundtrip_by_the_tables() {
    let request =
        MacCommand::BeaconRequest { nonce: Some(Nonce::new(&[0x29, 0x18, 0xFA, 0x9C]).unwrap()) };
    assert_eq!(request.encode(), vec![1, 0x29, 0x18, 0xFA, 0x9C]);
    assert_eq!(MacCommand::parse(&[1, 0x29, 0x18, 0xFA, 0x9C]), Ok(request));
    assert_eq!(MacCommand::parse(&[1]), Ok(MacCommand::BeaconRequest { nonce: None }));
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
    assert_eq!(MacCommand::parse(&[9, 7]), Ok(MacCommand::Other { number: 9, payload: vec![7] }));
    assert_eq!(MacCommand::parse(&[1, 1, 2, 3, 4, 5, 6, 7, 8, 9]), Err(Error::NonceLength(9)));
}

#[test]
fn a_signal_report_reads_its_four_bytes_and_a_request_ignores_what_follows() {
    assert_eq!(
        MacCommand::parse(&[3, 0xC4, 0x9C, 200, 30, 0xFF]),
        Ok(MacCommand::SignalReportResponse(SignalReport {
            rssi: -60,
            noise_floor: -100,
            lqi: 200,
            tx_power: 30,
        }))
    );
    assert_eq!(MacCommand::parse(&[2, 9, 9]), Ok(MacCommand::SignalReportRequest));
}

#[test]
fn a_parse_error_is_its_own_inner_error() {
    use winnow::error::ParserError;
    assert_eq!(
        <Error as ParserError<Input<'_>>>::into_inner(Error::NoCommand),
        Ok(Error::NoCommand)
    );
}

#[test]
fn a_network_name_holds_at_most_16_bytes() {
    assert_eq!(NetworkName::new("SIXTEEN-LETTERS!").unwrap().as_str(), "SIXTEEN-LETTERS!");
    assert_eq!(NetworkName::new("SEVENTEEN-LETTERS"), None);
    assert_eq!(NetworkName::new("ÅÅÅÅÅÅÅÅÅ"), None);
}
