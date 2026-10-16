// SPDX-License-Identifier: ISC

use packet_api::v1;

use crate::types::{arngll, netrom, rose, station};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {why}")]
pub struct Malformed {
    field: &'static str,
    why: String,
}

impl Malformed {
    fn new(field: &'static str, why: impl ToString) -> Self {
        Self { field, why: why.to_string() }
    }

    pub(super) fn of(field: &'static str, why: impl ToString) -> Self {
        Self::new(field, why)
    }

    pub(super) fn absent(field: &'static str) -> Self {
        Self::new(field, "is absent")
    }

    pub fn field(&self) -> &'static str {
        self.field
    }
}

impl TryFrom<&v1::ax25::Address> for station::Id {
    type Error = Malformed;

    fn try_from(address: &v1::ax25::Address) -> Result<Self, Malformed> {
        let call = station::Callsign::new(&address.callsign)
            .map_err(|why| Malformed::new("callsign", why))?;
        let ssid = u8::try_from(address.ssid)
            .ok()
            .and_then(station::Ssid::from_repr)
            .ok_or_else(|| Malformed::new("ssid", format!("{} is not 0 to 15", address.ssid)))?;
        Ok(Self::new(call, ssid))
    }
}

impl From<station::Id> for v1::ax25::Address {
    fn from(id: station::Id) -> Self {
        Self { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
    }
}

impl TryFrom<&v1::netrom::Alias> for netrom::Alias {
    type Error = Malformed;

    fn try_from(alias: &v1::netrom::Alias) -> Result<Self, Malformed> {
        Self::new(alias.alias.trim_end_matches(' '))
            .ok_or_else(|| Malformed::new("alias", format!("{:?} is not an alias", alias.alias)))
    }
}

impl From<netrom::Alias> for v1::netrom::Alias {
    fn from(alias: netrom::Alias) -> Self {
        Self { alias: alias.as_str().to_owned() }
    }
}

const DNIC_DIGITS: usize = 4;

impl TryFrom<&v1::rose::Address> for rose::Address {
    type Error = Malformed;

    fn try_from(address: &v1::rose::Address) -> Result<Self, Malformed> {
        Ok(Self::from_parts(digits("dnic", &address.dnic)?, digits("number", &address.number)?))
    }
}

fn digits<const N: usize>(field: &'static str, text: &str) -> Result<[rose::Digit; N], Malformed> {
    let refused = || Malformed::new(field, format!("{text:?} is not {N} digits"));
    let digits: Vec<rose::Digit> =
        text.bytes().map(rose::Digit::of_ascii).collect::<Option<_>>().ok_or_else(refused)?;
    digits.try_into().map_err(|_| refused())
}

impl From<rose::Address> for v1::rose::Address {
    fn from(address: rose::Address) -> Self {
        let digits = address.digits();
        let (dnic, number) = digits.split_at(DNIC_DIGITS);
        Self { dnic: dnic.to_owned(), number: number.to_owned() }
    }
}

impl TryFrom<&v1::arngll::Address> for arngll::Address {
    type Error = Malformed;

    fn try_from(address: &v1::arngll::Address) -> Result<Self, Malformed> {
        Self::parse(&address.address).map_err(|why| Malformed::new("address", why))
    }
}

impl From<arngll::Address> for v1::arngll::Address {
    fn from(address: arngll::Address) -> Self {
        Self { address: address.to_string() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPid(u8);

impl TryFrom<u32> for ClientPid {
    type Error = Malformed;

    fn try_from(pid: u32) -> Result<Self, Malformed> {
        let byte = u8::try_from(pid)
            .map_err(|_| Malformed::new("pid", format!("{pid} is not 0 to 255")))?;
        match owner(byte) {
            Some(owner) => {
                Err(Malformed::new("pid", format!("{byte:#04X} is the implementation's ({owner})")))
            }
            None => Ok(Self(byte)),
        }
    }
}

fn owner(pid: u8) -> Option<&'static str> {
    match pid {
        0x01 => Some("ROSE"),
        0x08 => Some("segmentation"),
        0xCF => Some("NET/ROM"),
        _ => None,
    }
}

impl From<ClientPid> for u32 {
    fn from(pid: ClientPid) -> Self {
        u32::from(pid.0)
    }
}
