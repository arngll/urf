// SPDX-License-Identifier: ISC

use std::cell::UnsafeCell;
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;
use std::sync::{Mutex, PoisonError};

use libc::{c_char, c_int};

use super::{Entry, ax25, callsign_of, entries, netrom, rose};
use crate::errno::{Errno, preserving_errno};
use crate::ports::netrom::shell::ports;
use crate::static_text::StaticText;
use crate::{file, memory};

const CALLS: &CStr = c"/proc/net/ax25_calls";
const LONGEST_CALLSIGN: usize = "KZ2YAB-15".len();

static CALLSIGN: StaticText<{ LONGEST_CALLSIGN + 1 }> = StaticText::new();
static LINK: Found<ax25::Link> = Found::new();
static NEIGHBOR: Found<netrom::NetromNeighbor> = Found::new();
static NODE: Found<netrom::NetromNode> = Found::new();

trait Listed: Entry {
    const FILE: &'static CStr;

    fn next(&mut self) -> &mut *mut Self;
}

macro_rules! listed {
    ($($entry:ty: $file:literal),* $(,)?) => {
        $(impl Listed for $entry {
            const FILE: &'static CStr = $file;

            fn next(&mut self) -> &mut *mut Self {
                &mut self.next
            }
        })*
    };
}

listed! {
    ax25::Link: c"/proc/net/ax25",
    ax25::Route: c"/proc/net/ax25_route",
    netrom::NetromSocket: c"/proc/net/nr",
    netrom::NetromNeighbor: c"/proc/net/nr_neigh",
    netrom::NetromNode: c"/proc/net/nr_nodes",
    rose::RoseSocket: c"/proc/net/rose",
    rose::RoseNeighbor: c"/proc/net/rose_neigh",
    rose::RoseNode: c"/proc/net/rose_nodes",
    rose::Switched: c"/proc/net/rose_routes",
}

struct Found<E> {
    writing: Mutex<()>,
    entry: UnsafeCell<MaybeUninit<E>>,
}

// SAFETY: We write `entry` only in `set`, which holds `writing`, so two threads
// never write it at once. We never read it. The program reads it through the
// pointer that `set` returns, and like the text of `ax25_ntoa` it is valid until
// the next call, so a program must not read it while another thread calls.
unsafe impl<E> Sync for Found<E> {}

impl<E: Listed> Found<E> {
    const fn new() -> Self {
        Self { writing: Mutex::new(()), entry: UnsafeCell::new(MaybeUninit::uninit()) }
    }

    fn set(&self, mut entry: E) -> *mut E {
        *entry.next() = ptr::null_mut();
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let found = self.entry.get().cast::<E>();
        // SAFETY: `found` points to our own static, which has the size and
        // alignment of an `E`. We hold `writing`, so no other thread writes it.
        unsafe { found.write(entry) };
        found
    }

    fn set_or_null(&self, entry: Option<E>) -> *mut E {
        entry.map_or(ptr::null_mut(), |entry| self.set(entry))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_ax25() -> *mut ax25::Link {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_ax25(list: *mut ax25::Link) {
    // SAFETY: The caller of `free_proc_ax25` must pass null or a list that
    // `read_proc_ax25` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_ax25_route() -> *mut ax25::Route {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_ax25_route(list: *mut ax25::Route) {
    // SAFETY: The caller of `free_proc_ax25_route` must pass null or a list that
    // `read_proc_ax25_route` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_nr() -> *mut netrom::NetromSocket {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_nr(list: *mut netrom::NetromSocket) {
    // SAFETY: The caller of `free_proc_nr` must pass null or a list that
    // `read_proc_nr` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_nr_neigh() -> *mut netrom::NetromNeighbor {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_nr_neigh(list: *mut netrom::NetromNeighbor) {
    // SAFETY: The caller of `free_proc_nr_neigh` must pass null or a list that
    // `read_proc_nr_neigh` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_nr_nodes() -> *mut netrom::NetromNode {
    list_or_null(nodes())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_nr_nodes(list: *mut netrom::NetromNode) {
    // SAFETY: The caller of `free_proc_nr_nodes` must pass null or a list that
    // `read_proc_nr_nodes` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_rs() -> *mut rose::RoseSocket {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_rs(list: *mut rose::RoseSocket) {
    // SAFETY: The caller of `free_proc_rs` must pass null or a list that
    // `read_proc_rs` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_rs_neigh() -> *mut rose::RoseNeighbor {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_rs_neigh(list: *mut rose::RoseNeighbor) {
    // SAFETY: The caller of `free_proc_rs_neigh` must pass null or a list that
    // `read_proc_rs_neigh` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_rs_nodes() -> *mut rose::RoseNode {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_rs_nodes(list: *mut rose::RoseNode) {
    // SAFETY: The caller of `free_proc_rs_nodes` must pass null or a list that
    // `read_proc_rs_nodes` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn read_proc_rs_routes() -> *mut rose::Switched {
    list_or_null(read())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_proc_rs_routes(list: *mut rose::Switched) {
    // SAFETY: The caller of `free_proc_rs_routes` must pass null or a list that
    // `read_proc_rs_routes` returned and nothing has freed.
    unsafe { free(list) }
}

#[unsafe(no_mangle)]
pub extern "C" fn get_call(user: c_int) -> *mut c_char {
    let calls = match preserving_errno(|| file::contents(CALLS)) {
        Ok(calls) => calls,
        Err(errno) => {
            errno.set();
            return ptr::null_mut();
        }
    };
    callsign_of(&calls, user).map_or(ptr::null_mut(), |callsign| CALLSIGN.set(callsign))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_link(
    source: *const c_char,
    destination: *const c_char,
    device: *const c_char,
) -> *mut ax25::Link {
    // SAFETY: The caller of `find_link` must pass null or a null-terminated
    // string for each. We are done with them before we return.
    let ends =
        unsafe { (memory::string(source), memory::string(destination), memory::string(device)) };
    let (Some(source), Some(destination), Some(device)) = ends else { return ptr::null_mut() };
    let links = read_or_set_errno(read::<ax25::Link>());
    LINK.set_or_null(links.into_iter().find(|link| link.is_between(source, destination, device)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_neigh(
    addr: c_int,
    list: *mut netrom::NetromNeighbor,
) -> *mut netrom::NetromNeighbor {
    if list.is_null() {
        let neighbors = read_or_set_errno(read::<netrom::NetromNeighbor>());
        return NEIGHBOR.set_or_null(neighbors.into_iter().find(|entry| entry.addr == addr));
    }
    // SAFETY: The caller of `find_neigh` must pass null or a list that
    // `read_proc_nr_neigh` returned and nothing has freed.
    unsafe { find(list, |entry| entry.addr == addr) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_node(
    name: *const c_char,
    list: *mut netrom::NetromNode,
) -> *mut netrom::NetromNode {
    // SAFETY: The caller of `find_node` must pass null or a null-terminated
    // string. We are done with it before we return.
    let Some(name) = (unsafe { memory::string(name) }) else { return ptr::null_mut() };
    if list.is_null() {
        let nodes = read_or_set_errno(nodes());
        return NODE.set_or_null(nodes.into_iter().find(|node| node.is_named(name)));
    }
    // SAFETY: The caller of `find_node` must pass null or a list that
    // `read_proc_nr_nodes` returned and nothing has freed.
    unsafe { find(list, |node| node.is_named(name)) }
}

fn read<E: Listed>() -> Result<Vec<E>, Errno> {
    preserving_errno(|| file::contents(E::FILE)).map(|text| entries(&text))
}

fn nodes() -> Result<Vec<netrom::NetromNode>, Errno> {
    let own = ports().iter().map(netrom::NetromNode::of_port);
    Ok(own.chain(read()?).collect())
}

fn read_or_set_errno<E>(read: Result<Vec<E>, Errno>) -> Vec<E> {
    read.unwrap_or_else(|errno| {
        errno.set();
        Vec::new()
    })
}

fn list_or_null<E: Listed>(read: Result<Vec<E>, Errno>) -> *mut E {
    let entries = read_or_set_errno(read);
    entries.into_iter().rev().fold(ptr::null_mut(), |rest, mut entry| {
        *entry.next() = rest;
        Box::into_raw(Box::new(entry))
    })
}

unsafe fn free<E: Listed>(mut list: *mut E) {
    while !list.is_null() {
        // SAFETY: `list` is not null, and the caller of `free` promises that it
        // came from `list_or_null`, which made each entry with `Box::into_raw`.
        // We take each one once.
        let mut entry = unsafe { Box::from_raw(list) };
        list = *entry.next();
    }
}

unsafe fn find<E: Listed>(mut list: *mut E, wanted: impl Fn(&E) -> bool) -> *mut E {
    // SAFETY: The caller of `find` promises a list whose every entry is valid,
    // and which ends with a null pointer, for which `as_mut` returns `None`.
    while let Some(entry) = unsafe { list.as_mut() } {
        if wanted(entry) {
            break;
        }
        list = *entry.next();
    }
    list
}
