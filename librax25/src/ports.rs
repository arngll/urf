// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};
use std::fmt;

use libc::{c_int, sa_family_t};

pub(crate) mod ax25;
#[cfg(not(test))]
pub(crate) mod loaded;
pub(crate) mod netrom;
mod rose;
#[cfg(test)]
mod tests;

const HARDWARE_ADDRESS: usize = 14;

pub(crate) trait Protocol: fmt::Debug + Eq + 'static {
    const INTERFACE_TYPE: sa_family_t;
    const KEEPS_A_PORT_WITHOUT_ITS_INTERFACE: bool;

    type Address: Copy + Eq + fmt::Debug + fmt::Display;
    type Settings: Eq + fmt::Debug;

    fn parse_address(field: &[u8]) -> Result<Self::Address, NotAPort>;
    fn parse_settings(fields: &mut Fields<'_>) -> Result<Self::Settings, NotAPort>;
    fn hardware_address(octets: [u8; HARDWARE_ADDRESS]) -> Self::Address;
    fn is_same_address(one: Self::Address, other: Self::Address) -> bool;

    fn repeated_setting(_: &Self::Settings, _: &Self::Settings) -> Option<NotAPort> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotAPort {
    TooFewFields,
    NullOctet,
    Address(String),
    Alias,
    Number(&'static str),
    RepeatedName,
    RepeatedAddress,
    RepeatedAlias,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) line: usize,
    pub(crate) why: NotAPort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: CString,
    pub(crate) kind: sa_family_t,
    pub(crate) address: [u8; HARDWARE_ADDRESS],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Device {
    Interface(CString),
    Missing,
    NoInterfaces,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Entry<P: Protocol> {
    pub(crate) name: CString,
    pub(crate) address: P::Address,
    pub(crate) address_text: CString,
    pub(crate) settings: P::Settings,
    pub(crate) description: CString,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Port<P: Protocol> {
    pub(crate) entry: Entry<P>,
    pub(crate) device: Device,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Table<P: Protocol> {
    ports: Vec<Port<P>>,
}

pub(crate) struct Fields<'a>(&'a [u8]);

impl fmt::Display for NotAPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooFewFields => f.write_str("the line ends before its last field"),
            Self::NullOctet => f.write_str("the line has a null octet in it"),
            Self::Address(why) => f.write_str(why),
            Self::Alias => f.write_str("the alias is longer than six characters"),
            Self::Number(field) => write!(f, "the {field} is out of range"),
            Self::RepeatedName => f.write_str("an earlier port has the same name"),
            Self::RepeatedAddress => f.write_str("an earlier port has the same address"),
            Self::RepeatedAlias => f.write_str("an earlier port has the same alias"),
        }
    }
}

impl<'a> Fields<'a> {
    pub(crate) fn next(&mut self) -> Result<&'a [u8], NotAPort> {
        let line = self.0;
        let start = line.iter().position(|&octet| !is_blank(octet));
        let line = &line[start.ok_or(NotAPort::TooFewFields)?..];
        let end = line.iter().position(|&octet| is_blank(octet));
        let (field, rest) = line.split_at(end.unwrap_or(line.len()));
        self.0 = rest.get(1..).unwrap_or_default();
        Ok(field)
    }

    pub(crate) fn number(&mut self, field: &'static str, least: c_int) -> Result<c_int, NotAPort> {
        let number = leading_number(self.next()?).filter(|&number| number >= least);
        number.ok_or(NotAPort::Number(field))
    }

    fn description(self) -> Result<&'a [u8], NotAPort> {
        if self.0.is_empty() { Err(NotAPort::TooFewFields) } else { Ok(self.0) }
    }
}

impl<P: Protocol> Entry<P> {
    pub(crate) fn parse(line: &[u8]) -> Result<Self, NotAPort> {
        let mut fields = Fields(line);
        let name = c_string(fields.next()?)?;
        let address = P::parse_address(fields.next()?)?;
        let settings = P::parse_settings(&mut fields)?;
        let description = c_string(fields.description()?)?;
        let address_text = c_string(address.to_string().as_bytes())?;
        Ok(Self { name, address, address_text, settings, description })
    }

    fn is_named(&self, name: &[u8]) -> bool {
        self.name.as_bytes().eq_ignore_ascii_case(name)
    }

    fn repeats(&self, earlier: &Self) -> Option<NotAPort> {
        if self.is_named(earlier.name.as_bytes()) {
            Some(NotAPort::RepeatedName)
        } else if P::is_same_address(self.address, earlier.address) {
            Some(NotAPort::RepeatedAddress)
        } else {
            P::repeated_setting(&self.settings, &earlier.settings)
        }
    }
}

impl<P: Protocol> Port<P> {
    pub(crate) fn device(&self) -> Option<&CStr> {
        match &self.device {
            Device::Interface(name) => Some(name),
            Device::Missing => None,
            Device::NoInterfaces => Some(&self.entry.name),
        }
    }

    pub(crate) fn configured_device(&self) -> &CStr {
        self.device().unwrap_or(&self.entry.name)
    }

    pub(crate) fn has_interface(&self) -> bool {
        matches!(self.device, Device::Interface(_))
    }
}

impl<P: Protocol> Default for Table<P> {
    fn default() -> Self {
        Self { ports: Vec::new() }
    }
}

impl<P: Protocol> Table<P> {
    pub(crate) fn read(text: &[u8], interfaces: &[Interface]) -> (Self, Vec<Refused>) {
        let interfaces: Vec<_> =
            interfaces.iter().filter(|interface| interface.kind == P::INTERFACE_TYPE).collect();
        let mut table = Self::default();
        let mut refused = Vec::new();
        for (index, line) in text.split(|&octet| octet == b'\n').enumerate() {
            if line.is_empty() || line.starts_with(b"#") {
                continue;
            }
            if let Err(why) = table.add(line, &interfaces) {
                refused.push(Refused { line: index + 1, why });
            }
        }
        (table, refused)
    }

    pub(crate) fn ports(&self) -> &[Port<P>] {
        &self.ports
    }

    pub(crate) fn named(&self, name: &[u8]) -> Option<&Port<P>> {
        self.ports.iter().find(|port| port.entry.is_named(name))
    }

    pub(crate) fn after(&self, name: &[u8]) -> Option<&Port<P>> {
        let mut ports = self.ports.iter().skip_while(|port| !port.entry.is_named(name));
        ports.nth(1)
    }

    pub(crate) fn on_device(&self, device: &[u8]) -> Option<&Port<P>> {
        self.ports.iter().find(|port| port.configured_device().to_bytes() == device)
    }

    pub(crate) fn at_address(&self, address: P::Address) -> Option<&Port<P>> {
        self.ports.iter().find(|port| P::is_same_address(port.entry.address, address))
    }

    fn add(&mut self, line: &[u8], interfaces: &[&Interface]) -> Result<(), NotAPort> {
        let entry = Entry::<P>::parse(line)?;
        if let Some(why) = self.ports.iter().find_map(|port| entry.repeats(&port.entry)) {
            return Err(why);
        }
        let interface = interfaces.iter().find(|interface| {
            P::is_same_address(P::hardware_address(interface.address), entry.address)
        });
        let device = match interface {
            Some(interface) => Device::Interface(interface.name.clone()),
            None if interfaces.is_empty() => Device::NoInterfaces,
            None if P::KEEPS_A_PORT_WITHOUT_ITS_INTERFACE => Device::Missing,
            None => return Ok(()),
        };
        self.ports.push(Port { entry, device });
        Ok(())
    }
}

fn is_blank(octet: u8) -> bool {
    matches!(octet, b' ' | b'\t')
}

fn c_string(text: &[u8]) -> Result<CString, NotAPort> {
    CString::new(text).map_err(|_| NotAPort::NullOctet)
}

fn leading_number(text: &[u8]) -> Option<c_int> {
    let sign = usize::from(text.starts_with(b"-") || text.starts_with(b"+"));
    let digits = text[sign..].iter().take_while(|octet| octet.is_ascii_digit()).count();
    if digits == 0 {
        return Some(0);
    }
    std::str::from_utf8(&text[..sign + digits]).ok()?.parse().ok()
}
