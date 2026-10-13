// SPDX-License-Identifier: ISC

use super::*;

fn station(callsign: &str, ssid: u32) -> Station {
    Station {
        callsign: callsign.into(),
        ssid,
    }
}

fn ax25(src: Option<Station>, via: Vec<Station>) -> packet_api::message::Addressing {
    packet_api::message::Addressing::Ax25(packet_api::Ax25Datagram {
        src,
        dst: Some(station("W1AW", 5)),
        via,
        pid: Some(0xF0),
    })
}

#[test]
fn a_datagram_names_its_stations_as_they_are_written() {
    assert_eq!(
        addressed(&ax25(Some(station("KZ2X", 0)), vec![station("N7LEM", 1)])).unwrap(),
        "AX.25 KZ2X > W1AW-5 via N7LEM-1 pid 0xf0"
    );
}

#[test]
fn a_station_that_is_not_one_is_an_error() {
    assert_eq!(
        addressed(&ax25(Some(station("KZ2X", 16)), vec![]))
            .unwrap_err()
            .to_string(),
        "SSID 16 is out of range (0-15)"
    );
    assert_eq!(
        addressed(&ax25(Some(station("KZ2X", 0)), vec![station("K*X", 0)]))
            .unwrap_err()
            .to_string(),
        "\"K*X\" is not a station: invalid character in callsign: *"
    );
    assert_eq!(
        addressed(&ax25(None, vec![])).unwrap_err().to_string(),
        "an AX.25 datagram with no source"
    );
}
