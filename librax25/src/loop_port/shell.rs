// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};
use std::io;
use std::sync::OnceLock;

use libc::{c_char, c_int};

use super::Config;
use crate::errno::{Errno, preserving_errno, returned};
use crate::file;
use crate::message::report;
use crate::ports::loaded::path_of;

const FILE: &str = "ax25common.conf";

#[unsafe(no_mangle)]
pub extern "C" fn ax25common_default_config() -> *const c_char {
    static PATH: OnceLock<CString> = OnceLock::new();
    PATH.get_or_init(|| path_of(FILE)).as_ptr()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25common_config_load(path: *const c_char, config: *mut Config) -> c_int {
    if path.is_null() || config.is_null() {
        return returned(Err(Errno(libc::EFAULT)));
    }
    // SAFETY: `path` is not null, as we checked above, and the caller of
    // `ax25common_config_load` must pass a null-terminated string. We are done
    // with it before we return.
    match preserving_errno(|| load(unsafe { CStr::from_ptr(path) })) {
        Ok(loaded) => {
            // SAFETY: `config` is not null, as we checked above, and the caller
            // of `ax25common_config_load` must pass a structure we may write.
            unsafe { config.write(loaded) };
            0
        }
        Err(errno) => returned(Err(errno)),
    }
}

fn load(path: &CStr) -> Result<Config, Errno> {
    let text = match file::contents(path) {
        Ok(text) => text,
        Err(Errno(libc::ENOENT)) => return Ok(Config::DEFAULT),
        Err(errno) => {
            let why = io::Error::from_raw_os_error(errno.0);
            report(format_args!("cannot read {}: {why}", path.to_bytes().escape_ascii()));
            return Err(errno);
        }
    };
    Config::read(&text).map_err(|refused| {
        let path = path.to_bytes().escape_ascii();
        report(format_args!("{path}, line {}: {}", refused.line, refused.why));
        Errno(libc::EINVAL)
    })
}
