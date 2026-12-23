// SPDX-License-Identifier: ISC

use std::mem::offset_of;

use libc::{c_char, c_int, sa_family_t};

use super::{Fields, HARDWARE_ADDRESS, NotAPort, Port, Protocol};
use crate::ax25::{Address, Difference};
use crate::field::text;

#[cfg(not(test))]
pub(crate) mod shell;
#[cfg(test)]
mod tests;

const NO_NUMBER: c_int = -1;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Ax25;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) baud: c_int,
    pub(crate) paclen: c_int,
    pub(crate) window: c_int,
}

#[expect(dead_code, reason = "librax25 opens no WAMPES or AGWPE port")]
#[expect(
    clippy::enum_variant_names,
    reason = "C programs use the variants without the enum's name"
)]
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Backend {
    Ax25PortNone = 0,
    Ax25PortKernel,
    Ax25PortWampes,
    Ax25PortAgwpe,
}

#[repr(C)]
pub(crate) struct PortInfo {
    pub(crate) backend: Backend,
    pub(crate) call: [c_char; 16],
    pub(crate) dev: [c_char; 64],
    pub(crate) desc: [c_char; 80],
    pub(crate) baud: c_int,
    pub(crate) window: c_int,
    pub(crate) paclen: c_int,
    pub(crate) port: c_int,
    pub(crate) channel: c_int,
    pub(crate) upstream: [c_char; 24],
    pub(crate) node: [c_char; 32],
}

const _: () = {
    assert!(size_of::<PortInfo>() == 240);
    assert!(offset_of!(PortInfo, backend) == 0);
    assert!(offset_of!(PortInfo, call) == 4);
    assert!(offset_of!(PortInfo, dev) == 20);
    assert!(offset_of!(PortInfo, desc) == 84);
    assert!(offset_of!(PortInfo, baud) == 164);
    assert!(offset_of!(PortInfo, window) == 168);
    assert!(offset_of!(PortInfo, paclen) == 172);
    assert!(offset_of!(PortInfo, port) == 176);
    assert!(offset_of!(PortInfo, channel) == 180);
    assert!(offset_of!(PortInfo, upstream) == 184);
    assert!(offset_of!(PortInfo, node) == 208);
};

impl Protocol for Ax25 {
    const INTERFACE_TYPE: sa_family_t = libc::ARPHRD_AX25;
    const KEEPS_A_PORT_WITHOUT_ITS_INTERFACE: bool = true;

    type Address = Address;
    type Settings = Settings;

    fn parse_address(field: &[u8]) -> Result<Address, NotAPort> {
        parse_station(field)
    }

    fn parse_settings(fields: &mut Fields<'_>) -> Result<Settings, NotAPort> {
        let baud = fields.number("speed", 0)?;
        let paclen = fields.number("packet length", 1)?;
        let window = fields.number("window", 1)?;
        Ok(Settings { baud, paclen, window })
    }

    fn hardware_address(octets: [u8; HARDWARE_ADDRESS]) -> Address {
        station_address(octets)
    }

    fn is_same_address(one: Address, other: Address) -> bool {
        one.difference(other) == Difference::None
    }
}

impl PortInfo {
    pub(crate) fn of(port: Option<&Port<Ax25>>) -> Self {
        let mut info = Self {
            backend: Backend::Ax25PortNone,
            call: [0; 16],
            dev: [0; 64],
            desc: [0; 80],
            baud: 0,
            window: 0,
            paclen: 0,
            port: NO_NUMBER,
            channel: NO_NUMBER,
            upstream: [0; 24],
            node: [0; 32],
        };
        let Some(port) = port else { return info };
        if port.has_interface() {
            info.backend = Backend::Ax25PortKernel;
        }
        info.call = text(port.entry.address_text.to_bytes());
        info.dev = text(port.configured_device().to_bytes());
        info.desc = text(port.entry.description.to_bytes());
        info.baud = port.entry.settings.baud;
        info.window = port.entry.settings.window;
        info.paclen = port.entry.settings.paclen;
        info
    }
}

pub(super) fn parse_station(field: &[u8]) -> Result<Address, NotAPort> {
    match Address::parse(field) {
        Ok(address) if address.has_callsign() => Ok(address),
        Ok(_) => Err(NotAPort::Address("the port has no callsign".to_owned())),
        Err(why) => Err(NotAPort::Address(format!(
            "\"{}\" is not an AX.25 address: {why}",
            field.escape_ascii()
        ))),
    }
}

pub(super) fn station_address(octets: [u8; HARDWARE_ADDRESS]) -> Address {
    let [a, b, c, d, e, f, ssid, ..] = octets;
    Address([a, b, c, d, e, f, ssid])
}
