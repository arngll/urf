// SPDX-License-Identifier: ISC

use std::ffi::CString;
use std::sync::OnceLock;

use libc::{c_char, c_int};

use super::{Ax25, NO_NUMBER, PortInfo};
use crate::ax25::Address;
use crate::errno::Errno;
use crate::memory;
use crate::ports::Port;
use crate::ports::loaded::{Loaded, path_of, returned};

const FILE: &str = "axports";

static PORTS: Loaded<Ax25> = Loaded::from(FILE);

pub(crate) fn port_named(name: &[u8]) -> Option<&'static Port<Ax25>> {
    if PORTS.table().is_none() {
        PORTS.load();
    }
    PORTS.table()?.named(name)
}

#[unsafe(no_mangle)]
pub extern "C" fn ax25_config_load_ports() -> c_int {
    PORTS.load()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_next(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_next` must pass null or a
    // null-terminated string, which is what `port_after` needs.
    let port = unsafe { PORTS.port_after(name) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_name(device: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_name` must pass null or a
    // null-terminated string, which is what `port_on` needs.
    let port = unsafe { PORTS.port_on(device) };
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_addr(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_addr` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.address_text.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_dev(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_dev` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.and_then(Port::device))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_conf_dev(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_conf_dev` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(Port::configured_device))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_port(address: *const Address) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_port` must pass null or an
    // address, which is seven octets of any value.
    let Some(&address) = (unsafe { address.as_ref() }) else { return returned(None) };
    if address.is_null() {
        return returned(Some(c"*"));
    }
    let port = PORTS.table().and_then(|table| table.at_address(address));
    returned(port.map(|port| port.entry.name.as_c_str()))
}

#[unsafe(no_mangle)]
pub extern "C" fn ax25_config_ports_file() -> *const c_char {
    static PATH: OnceLock<CString> = OnceLock::new();
    PATH.get_or_init(|| path_of(FILE)).as_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_port_is_kernel(name: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_config_port_is_kernel` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    c_int::from(port.is_some_and(Port::has_interface))
}

#[unsafe(no_mangle)]
pub extern "C" fn ax25_config_kernel_ports() -> c_int {
    let ports = PORTS.table().map_or(&[][..], |table| table.ports());
    ports.iter().filter(|port| port.has_interface()).count() as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_window(name: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_config_get_window` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    port.map_or(0, |port| port.entry.settings.window)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_paclen(name: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_config_get_paclen` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    port.map_or(0, |port| port.entry.settings.paclen)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_baud(name: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_config_get_baud` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    port.map_or(0, |port| port.entry.settings.baud)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_config_get_desc(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller of `ax25_config_get_desc` must pass null or a
    // null-terminated string, which is what `port` needs.
    let port = unsafe { PORTS.port(name) };
    returned(port.map(|port| port.entry.description.as_c_str()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_port_info(name: *const c_char, info: *mut PortInfo) -> c_int {
    // SAFETY: The caller of `ax25_port_info` must pass null or a
    // null-terminated string. We are done with it before we return.
    let name = unsafe { memory::string(name) }.unwrap_or_default();
    if name.is_empty() || info.is_null() {
        return -1;
    }
    let port = PORTS.table().and_then(|table| table.named(name));
    // SAFETY: `info` is not null, as we checked above, and the caller of
    // `ax25_port_info` must pass an `ax25_port_info` that we may write.
    unsafe { info.write(PortInfo::of(port)) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_port_number(name: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_port_number` must pass null or a
    // null-terminated string. We are done with it before we return.
    let name = unsafe { memory::string(name) }.unwrap_or_default();
    let errno = if name.is_empty() { libc::EINVAL } else { libc::EADDRNOTAVAIL };
    Errno(errno).set();
    NO_NUMBER
}
