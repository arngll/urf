// SPDX-License-Identifier: ISC

use libc::{c_char, c_int};

use super::Netrom;
use crate::ax25::Address;
use crate::ports::loaded::{Loaded, returned};
use crate::ports::{Port, Table};

static PORTS: Loaded<Netrom> = Loaded::from("nrports");

pub(crate) fn ports() -> &'static [Port<Netrom>] {
    PORTS.table().map_or(&[], Table::ports)
}

#[unsafe(no_mangle)]
pub extern "C" fn nr_config_load_ports() -> c_int {
    PORTS.load()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_next(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_next` must pass null or a
    // null-terminated string, which is what `port_after` needs.
    let port = unsafe { PORTS.port_after(name) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_name(device: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_name` must pass null or a
    // null-terminated string, which is what `port_on` needs.
    let port = unsafe { PORTS.port_on(device) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_addr(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_addr` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.address_text.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_dev(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_dev` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.and_then(Port::device))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_port(address: *const Address) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_port` must pass null or an address,
    // which is seven octets of any value.
    let Some(&address) = (unsafe { address.as_ref() }) else { return returned(None) };
    if address.is_null() {
        return returned(Some(c"*"));
    }
    let port = PORTS.table().and_then(|table| table.at_address(address));
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_alias(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_alias` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.settings.alias.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_paclen(name: *const c_char) -> c_int {
    // SAFETY: The caller of `nr_config_get_paclen` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    port.map_or(0, |port| port.entry.settings.paclen)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nr_config_get_desc(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `nr_config_get_desc` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.description.as_c_str()))
}
