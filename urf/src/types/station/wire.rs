// SPDX-License-Identifier: ISC

use super::{Callsign, Error, Id, Ssid};

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum WireError {
    /// A callsign the engine sent is not one.
    #[error("\"{callsign}\" is not a station: {source}")]
    NotAStation {
        /// The callsign as the engine spelled it.
        callsign: String,
        /// Why it is not a callsign.
        source: Error,
    },
    /// An SSID outside the four bits AX.25 gives it.
    #[error("SSID {0} is out of range (0-15)")]
    Ssid(u32),
}

impl From<&Id> for packet_api::Station {
    fn from(id: &Id) -> Self {
        Self { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
    }
}

impl From<Id> for packet_api::Station {
    fn from(id: Id) -> Self {
        Self::from(&id)
    }
}

impl TryFrom<&packet_api::Station> for Id {
    type Error = WireError;

    fn try_from(station: &packet_api::Station) -> Result<Self, WireError> {
        let ssid = u8::try_from(station.ssid)
            .ok()
            .and_then(Ssid::from_repr)
            .ok_or(WireError::Ssid(station.ssid))?;
        Callsign::new(&station.callsign)
            .map(|call| Self::new(call, ssid))
            .map_err(|source| WireError::NotAStation { callsign: station.callsign.clone(), source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_station_goes_to_the_engine_as_its_callsign_and_ssid() {
        let station = packet_api::Station::from(Id::parse("vk2dot-5").unwrap());
        assert_eq!(station, packet_api::Station { callsign: "VK2DOT".to_owned(), ssid: 5 });
    }

    fn id(text: &str) -> Id {
        Id::parse(text).unwrap()
    }

    /// NJ7P-7 is the callsign NJ7P and the SSID 7.
    #[test]
    fn a_station_crosses_as_its_callsign_and_ssid() {
        assert_eq!(
            packet_api::Station::from(id("NJ7P-7")),
            packet_api::Station { callsign: "NJ7P".into(), ssid: 7 }
        );
    }

    /// A station with no SSID has the SSID 0.
    #[test]
    fn ssid_zero_crosses_as_zero() {
        assert_eq!(
            packet_api::Station::from(id("NJ7P")),
            packet_api::Station { callsign: "NJ7P".into(), ssid: 0 }
        );
    }

    /// The highest SSID, 15, is 15.
    #[test]
    fn ssid_fifteen_crosses_as_fifteen() {
        assert_eq!(
            packet_api::Station::from(id("W1AW-15")),
            packet_api::Station { callsign: "W1AW".into(), ssid: 15 }
        );
    }

    /// A one-character callsign is sent without its padding.
    #[test]
    fn a_one_character_callsign_crosses_without_padding() {
        assert_eq!(
            packet_api::Station::from(id("K-1")),
            packet_api::Station { callsign: "K".into(), ssid: 1 }
        );
    }
}
