// SPDX-License-Identifier: ISC

use super::*;

fn id(text: &str) -> protocol::station::Id {
    protocol::station::Id::try_from(text).unwrap()
}

/// NJ7P-7 is the callsign NJ7P and the SSID 7.
#[test]
fn a_station_crosses_as_its_callsign_and_ssid() {
    assert_eq!(
        wire_station(id("NJ7P-7")),
        packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 7
        }
    );
}

/// A station with no SSID has the SSID 0.
#[test]
fn ssid_zero_crosses_as_zero() {
    assert_eq!(
        wire_station(id("NJ7P")),
        packet_api::Station {
            callsign: "NJ7P".into(),
            ssid: 0
        }
    );
}

/// The highest SSID, 15, is 15.
#[test]
fn ssid_fifteen_crosses_as_fifteen() {
    assert_eq!(
        wire_station(id("W1AW-15")),
        packet_api::Station {
            callsign: "W1AW".into(),
            ssid: 15
        }
    );
}

/// A six-character callsign is sent whole.
#[test]
fn a_six_character_callsign_crosses_whole() {
    assert_eq!(
        wire_station(id("VK2DOT-5")),
        packet_api::Station {
            callsign: "VK2DOT".into(),
            ssid: 5
        }
    );
}

/// A one-character callsign is sent without its padding.
#[test]
fn a_one_character_callsign_crosses_without_padding() {
    assert_eq!(
        wire_station(id("K-1")),
        packet_api::Station {
            callsign: "K".into(),
            ssid: 1
        }
    );
}
