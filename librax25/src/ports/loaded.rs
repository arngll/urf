// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

use libc::{c_char, c_int};

use super::{Port, Protocol, Table};
use crate::errno::preserving_errno;
use crate::message::report;
use crate::{environment, file, interface, memory};

const DIRECTORY: &str = "/etc/ax25";
const DIRECTORY_VARIABLE: &str = "RAX25_CONFIG_DIRECTORY";

pub(super) struct Loaded<P: Protocol> {
    file: &'static str,
    table: AtomicPtr<Table<P>>,
}

impl<P: Protocol> Loaded<P> {
    pub(super) const fn from(file: &'static str) -> Self {
        Self { file, table: AtomicPtr::new(ptr::null_mut()) }
    }

    pub(super) fn table(&self) -> Option<&'static Table<P>> {
        // SAFETY: The pointer is null or came from `Box::leak` in `publish`,
        // which wrote the table before it stored the pointer. Nothing changes
        // or frees a table after that.
        unsafe { self.table.load(Ordering::Acquire).as_ref() }
    }

    pub(super) fn load(&self) -> c_int {
        let path = path_of(self.file);
        let (table, failed) = preserving_errno(|| match file::contents(&path) {
            Ok(text) => (read_table(&path, &text), None),
            Err(errno) => {
                let why = io::Error::from_raw_os_error(errno.0);
                report(format_args!("cannot read {}: {why}", path.to_bytes().escape_ascii()));
                (Table::default(), Some(errno))
            }
        });
        let count = table.ports().len() as c_int;
        self.publish(table);
        if let Some(errno) = failed {
            errno.set();
        }
        count
    }

    pub(super) unsafe fn port(&self, name: *const c_char) -> Option<&'static Port<P>> {
        let table = self.table()?;
        // SAFETY: The caller of `port` promises that `name` is null or a
        // null-terminated string. We are done with it before we return.
        match unsafe { memory::string(name) } {
            Some(name) => table.named(name),
            None => table.ports().first(),
        }
    }

    pub(super) unsafe fn port_after(&self, name: *const c_char) -> Option<&'static Port<P>> {
        let table = self.table()?;
        // SAFETY: The caller of `port_after` promises that `name` is null or a
        // null-terminated string. We are done with it before we return.
        match unsafe { memory::string(name) } {
            Some(name) => table.after(name),
            None => table.ports().first(),
        }
    }

    pub(super) unsafe fn port_on(&self, device: *const c_char) -> Option<&'static Port<P>> {
        // SAFETY: The caller of `port_on` promises that `device` is null or a
        // null-terminated string. We are done with it before we return.
        self.table()?.on_device(unsafe { memory::string(device) }?)
    }

    fn publish(&self, table: Table<P>) {
        if self.table() != Some(&table) {
            self.table.store(Box::leak(Box::new(table)), Ordering::Release);
        }
    }
}

pub(super) fn path_of(file: &str) -> CString {
    static NAMED: OnceLock<Vec<u8>> = OnceLock::new();
    let directory = NAMED.get_or_init(|| {
        environment::variable(DIRECTORY_VARIABLE)
            .map_or_else(|| DIRECTORY.into(), OsStringExt::into_vec)
    });
    let path = [directory, b"/".as_slice(), file.as_bytes()].concat();
    CString::new(path).expect("an environment variable has no null octet in it")
}

pub(super) fn returned(text: Option<&'static CStr>) -> *mut c_char {
    text.map_or(ptr::null_mut(), |text| text.as_ptr().cast_mut())
}

fn read_table<P: Protocol>(path: &CStr, text: &[u8]) -> Table<P> {
    let (table, refused) = Table::read(text, &interface::up());
    for refused in refused {
        let path = path.to_bytes().escape_ascii();
        report(format_args!("{path}, line {}: {}", refused.line, refused.why));
    }
    table
}
