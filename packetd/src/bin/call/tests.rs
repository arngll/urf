// SPDX-License-Identifier: ISC

use super::*;

fn ui(source: Option<&str>, via: &[&str]) -> v1::ax25::UiFrame {
    let address = |call: &str| v1::ax25::Address { callsign: call.into(), ssid: 0 };
    v1::ax25::UiFrame {
        source: source.map(address),
        destination: Some(v1::ax25::Address { callsign: "W1AW".into(), ssid: 5 }),
        via: via
            .iter()
            .map(|call| v1::ax25::Digipeater { address: Some(address(call)), repeated: true })
            .collect(),
        pid: 0xF0,
        command: true,
        poll: false,
        info: Vec::new(),
    }
}

#[test]
fn a_datagram_names_its_stations_as_they_are_written() {
    assert_eq!(
        ax25_shown(&ui(Some("KZ2X"), &["N7LEM"])).unwrap(),
        "AX.25 KZ2X > W1AW-5 via N7LEM pid 0xf0"
    );
}

#[test]
fn a_datagram_with_no_source_is_an_error() {
    assert_eq!(
        ax25_shown(&ui(None, &[])).unwrap_err().to_string(),
        "an AX.25 datagram with no address"
    );
}
