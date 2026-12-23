// SPDX-License-Identifier: ISC

use std::ptr;
use std::sync::atomic::{AtomicU8, Ordering};

use libc::{c_char, c_int, sa_family_t};

use crate::ax25::{self, Difference, FullSockaddr, Path};
use crate::memory;
use crate::message::report;
use crate::rose;

const NULL_POINTER: &str = "an address function was given a null pointer";

static AX25_TEXT: Text<{ ax25::Address::LONGEST_TEXT + 1 }> = Text::new();
static ROSE_TEXT: Text<{ rose::Address::LONGEST_TEXT + 1 }> = Text::new();

#[unsafe(no_mangle)]
pub static null_ax25_address: [u8; 7] = ax25::Address::NULL.0;

struct Text<const N: usize>([AtomicU8; N]);

impl<const N: usize> Text<N> {
    const fn new() -> Self {
        Self([const { AtomicU8::new(0) }; N])
    }

    fn set(&self, text: &str) -> *mut c_char {
        let (_, characters) = self.0.split_last().expect("a text has room for its null");
        let octets = text.bytes().chain(std::iter::repeat(0));
        for (slot, octet) in characters.iter().zip(octets) {
            slot.store(octet, Ordering::Relaxed);
        }
        self.0.as_ptr().cast_mut().cast()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton_entry(text: *const c_char, address: *mut c_char) -> c_int {
    // SAFETY: The caller of `ax25_aton_entry` must pass a null-terminated
    // string and a buffer of seven octets. `read_entry` checks for null itself.
    status(unsafe { read_entry(text, address) }, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton_entry_or_exit(text: *const c_char, address: *mut c_char) {
    // SAFETY: The caller of `ax25_aton_entry_or_exit` must pass what the caller
    // of `ax25_aton_entry` must.
    or_exit(unsafe { read_entry(text, address) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton(text: *const c_char, path: *mut FullSockaddr) -> c_int {
    // SAFETY: The caller of `ax25_aton` must pass a null-terminated string and
    // a `full_sockaddr_ax25`. `read_path` checks for null itself.
    status(unsafe { read_path(text, path) }, size_of::<FullSockaddr>() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton_or_exit(text: *const c_char, path: *mut FullSockaddr) {
    // SAFETY: The caller of `ax25_aton_or_exit` must pass what the caller of
    // `ax25_aton` must.
    or_exit(unsafe { read_path(text, path) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton_arglist(
    words: *const *const c_char,
    path: *mut FullSockaddr,
) -> c_int {
    // SAFETY: The caller of `ax25_aton_arglist` must pass an array of
    // null-terminated strings that ends with a null pointer, and a
    // `full_sockaddr_ax25`. `read_words` checks for null itself.
    status(unsafe { read_words(words, path) }, size_of::<FullSockaddr>() as c_int)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_aton_arglist_or_exit(
    words: *const *const c_char,
    path: *mut FullSockaddr,
) {
    // SAFETY: The caller of `ax25_aton_arglist_or_exit` must pass what the
    // caller of `ax25_aton_arglist` must.
    or_exit(unsafe { read_words(words, path) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_ntoa(address: *const ax25::Address) -> *mut c_char {
    // SAFETY: The caller of `ax25_ntoa` must pass null or an AX.25 address,
    // which is seven octets of any value.
    let address = unsafe { address.as_ref() };
    AX25_TEXT.set(&address.map_or_default(ToString::to_string))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_cmp(one: *const ax25::Address, other: *const ax25::Address) -> c_int {
    // SAFETY: The caller of `ax25_cmp` must pass null or an AX.25 address for
    // each, which is seven octets of any value.
    let (one, other) = unsafe { (one.as_ref(), other.as_ref()) };
    let difference = match (one, other) {
        (Some(one), Some(other)) => one.difference(*other),
        _ => Difference::Callsign,
    };
    match difference {
        Difference::None => 0,
        Difference::Callsign => 1,
        Difference::Ssid => 2,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ax25_validate(address: *const c_char) -> c_int {
    // SAFETY: The caller of `ax25_validate` must pass null or an AX.25 address,
    // which is seven octets of any value and has no alignment to meet.
    let address = unsafe { address.cast::<ax25::Address>().as_ref() };
    c_int::from(address.is_some_and(|address| address.is_valid()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rose_aton(text: *const c_char, address: *mut c_char) -> c_int {
    // SAFETY: The caller of `rose_aton` must pass a null-terminated string and
    // a buffer of five octets. `read_rose` checks for null itself.
    status(unsafe { read_rose(text, address) }, 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rose_ntoa(address: *const rose::Address) -> *mut c_char {
    // SAFETY: The caller of `rose_ntoa` must pass null or a ROSE address, which
    // is five octets of any value.
    let address = unsafe { address.as_ref() };
    ROSE_TEXT.set(&address.map_or_default(ToString::to_string))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn rose_cmp(one: *const rose::Address, other: *const rose::Address) -> c_int {
    // SAFETY: The caller of `rose_cmp` must pass null or a ROSE address for
    // each, which is five octets of any value.
    let (one, other) = unsafe { (one.as_ref(), other.as_ref()) };
    c_int::from(one.is_none() || one != other)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strupr(text: *mut c_char) -> *mut c_char {
    // SAFETY: The caller of `strupr` must pass null or a null-terminated string
    // that we may write.
    unsafe { change_case(text, <[u8]>::make_ascii_uppercase) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlwr(text: *mut c_char) -> *mut c_char {
    // SAFETY: The caller of `strlwr` must pass null or a null-terminated string
    // that we may write.
    unsafe { change_case(text, <[u8]>::make_ascii_lowercase) }
}

fn status(result: Result<(), String>, done: c_int) -> c_int {
    match result {
        Ok(()) => done,
        Err(why) => {
            report(why);
            -1
        }
    }
}

fn or_exit(result: Result<(), String>) {
    if let Err(why) = result {
        report(why);
        // SAFETY: `exit` takes an integer. It runs the program's own exit
        // handlers, as the program asks for by calling an `_or_exit` function,
        // and we hold nothing that they could need.
        unsafe { libc::exit(libc::EXIT_FAILURE) };
    }
}

unsafe fn read_entry(text: *const c_char, address: *mut c_char) -> Result<(), String> {
    // SAFETY: The caller of `read_entry` promises that `text` is null or a
    // null-terminated string. We are done with it before we return.
    let text = unsafe { memory::string(text) }.ok_or(NULL_POINTER)?;
    let read = ax25::Address::parse(text)
        .map_err(|why| format!("\"{}\" is not an AX.25 address: {why}", text.escape_ascii()))?;
    // SAFETY: The caller of `read_entry` promises that `address` is null or
    // valid for writes of the seven octets of an address.
    unsafe { memory::write(&read.0, address.cast()) }.map_err(|_| NULL_POINTER.to_owned())
}

unsafe fn read_path(text: *const c_char, path: *mut FullSockaddr) -> Result<(), String> {
    // SAFETY: The caller of `read_path` promises that `text` is null or a
    // null-terminated string. We are done with it before we return.
    let text = unsafe { memory::string(text) }.ok_or(NULL_POINTER)?;
    let read = Path::parse(text).map_err(|why| why.to_string())?;
    // SAFETY: The caller of `read_path` promises that `path` is null or a
    // `full_sockaddr_ax25` that we may write.
    unsafe { write_path(&read, path) }
}

unsafe fn read_words(words: *const *const c_char, path: *mut FullSockaddr) -> Result<(), String> {
    if words.is_null() {
        return Err(NULL_POINTER.to_owned());
    }
    let words = (0..).map_while(|index| {
        // SAFETY: `words` is not null, as we checked above, and the caller of
        // `read_words` promises an array of null-terminated strings that ends
        // with a null pointer. `map_while` stops there, so `index` is never
        // past the end.
        unsafe { memory::string(*words.add(index)) }
    });
    let read = Path::from_words(words).map_err(|why| why.to_string())?;
    // SAFETY: The caller of `read_words` promises that `path` is null or a
    // `full_sockaddr_ax25` that we may write.
    unsafe { write_path(&read, path) }
}

unsafe fn write_path(read: &Path, path: *mut FullSockaddr) -> Result<(), String> {
    if path.is_null() {
        return Err(NULL_POINTER.to_owned());
    }
    let digipeaters = read.digipeaters();
    // SAFETY: `path` is not null, as we checked above, and the caller of
    // `write_path` promises that it is a `full_sockaddr_ax25` that we may
    // write. A `Path` has no more digipeaters than the structure has room for.
    // We make no reference to the structure, whose octets need not be
    // initialized.
    unsafe {
        (&raw mut (*path).family).write(libc::AF_AX25 as sa_family_t);
        (&raw mut (*path).call).write(read.destination());
        (&raw mut (*path).ndigis).write(digipeaters.len() as c_int);
        let first = (&raw mut (*path).digipeaters).cast();
        ptr::copy_nonoverlapping(digipeaters.as_ptr(), first, digipeaters.len());
    }
    Ok(())
}

unsafe fn read_rose(text: *const c_char, address: *mut c_char) -> Result<(), String> {
    // SAFETY: The caller of `read_rose` promises that `text` is null or a
    // null-terminated string. We are done with it before we return.
    let text = unsafe { memory::string(text) }.ok_or(NULL_POINTER)?;
    let read = rose::Address::parse(text)
        .map_err(|why| format!("\"{}\" is not a ROSE address: {why}", text.escape_ascii()))?;
    // SAFETY: The caller of `read_rose` promises that `address` is null or
    // valid for writes of the five octets of an address.
    unsafe { memory::write(&read.0, address.cast()) }.map_err(|_| NULL_POINTER.to_owned())
}

unsafe fn change_case(text: *mut c_char, change: impl FnOnce(&mut [u8])) -> *mut c_char {
    if !text.is_null() {
        // SAFETY: `text` is not null, and the caller of `change_case` promises
        // that it is a null-terminated string that we may write. Nothing else
        // uses it during the call, and the slice ends before the null.
        change(unsafe { std::slice::from_raw_parts_mut(text.cast(), libc::strlen(text)) });
    }
    text
}
