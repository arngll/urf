// SPDX-License-Identifier: ISC

use libc::{c_char, c_int};

use super::Rose;
use crate::ports::Port;
use crate::ports::loaded::{Loaded, returned};
use crate::rose::Address;

const PACKET_LENGTH: c_int = 128;

static PORTS: Loaded<Rose> = Loaded::from("rsports");

#[unsafe(no_mangle)]
pub extern "C" fn rs_config_load_ports() -> c_int {
    PORTS.load()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_next(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_next` must pass null or a
    // null-terminated string, which is what `port_after` needs.
    let port = unsafe { PORTS.port_after(name) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_name(device: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_name` must pass null or a
    // null-terminated string, which is what `port_on` needs.
    let port = unsafe { PORTS.port_on(device) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_addr(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_addr` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.address_text.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_dev(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_dev` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.and_then(Port::device))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_port(address: *const Address) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_port` must pass null or an address,
    // which is five octets of any value.
    let Some(&address) = (unsafe { address.as_ref() }) else { return returned(None) };
    let port = PORTS.table().and_then(|table| table.at_address(address));
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub extern "C" fn rs_config_get_paclen(_: *const c_char) -> c_int {
    PACKET_LENGTH
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rs_config_get_desc(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `rs_config_get_desc` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.description.as_c_str()))
}
