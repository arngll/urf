// SPDX-License-Identifier: ISC

use std::ffi::CString;

use libc::{c_int, sa_family_t};

use super::ax25::{parse_station, station_address};
use super::{Fields, HARDWARE_ADDRESS, NotAPort, Protocol, c_string};
use crate::ax25::{Address, Difference};

#[cfg(not(test))]
pub(crate) mod shell;
#[cfg(test)]
mod tests;

const LONGEST_ALIAS: usize = 6;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Netrom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) alias: CString,
    pub(crate) paclen: c_int,
}

impl Protocol for Netrom {
    const INTERFACE_TYPE: sa_family_t = libc::ARPHRD_NETROM;
    const KEEPS_A_PORT_WITHOUT_ITS_INTERFACE: bool = false;

    type Address = Address;
    type Settings = Settings;

    fn parse_address(field: &[u8]) -> Result<Address, NotAPort> {
        parse_station(field)
    }

    fn parse_settings(fields: &mut Fields<'_>) -> Result<Settings, NotAPort> {
        let alias = fields.next()?;
        if alias.len() > LONGEST_ALIAS {
            return Err(NotAPort::Alias);
        }
        let alias = c_string(&alias.to_ascii_uppercase())?;
        let paclen = fields.number("packet length", 1)?;
        Ok(Settings { alias, paclen })
    }

    fn hardware_address(octets: [u8; HARDWARE_ADDRESS]) -> Address {
        station_address(octets)
    }

    fn is_same_address(one: Address, other: Address) -> bool {
        one.difference(other) == Difference::None
    }

    fn repeated_setting(one: &Settings, earlier: &Settings) -> Option<NotAPort> {
        (one.alias == earlier.alias).then_some(NotAPort::RepeatedAlias)
    }
}
