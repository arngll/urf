// SPDX-License-Identifier: ISC

use std::cmp::Ordering;
use std::ffi::VaList;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use libc::{c_char, c_int, size_t};

use super::compression::{Compression, Failure};
use super::telnet::{DO_LINEMODE, IAC, WILL_ECHO, WONT_ECHO};
use super::{AXBUFLEN, Character, EOLMODE_GW, EOLMODE_TEXT, Input, Stream, is_packet_length};
use crate::errno::{Errno, preserving_errno, returned};
use crate::field::octets;
use crate::receive::read;
use crate::{kernel, memory};

const FAILED: c_int = -1;

unsafe extern "C" {
    fn vsnprintf(
        buffer: *mut c_char,
        room: size_t,
        format: *const c_char,
        arguments: VaList<'_>,
    ) -> c_int;
}

#[repr(C)]
struct Open {
    stream: Stream,
    input: Input,
    compression: Option<Box<Compression>>,
}

struct Streams(*mut Stream);

// SAFETY: The list is of streams that `axio_init` allocated, which belong to no
// thread. We follow and change it only while we hold the lock on `STREAMS`.
unsafe impl Send for Streams {}

static STREAMS: Mutex<Streams> = Mutex::new(Streams(ptr::null_mut()));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_init(
    input: c_int,
    output: c_int,
    packet_length: c_int,
    eol: *mut c_char,
) -> *mut Stream {
    // SAFETY: The caller of `axio_init` must pass an `eol` that is null or a
    // null-terminated string. We are done with it before we return.
    let eol = unsafe { memory::string(eol) }.unwrap_or_default();
    let Some(mut stream) = Stream::new(input, output, packet_length, eol) else {
        Errno(libc::EINVAL).set();
        return ptr::null_mut();
    };
    let mut streams = streams();
    stream.next = streams.0;
    let open = Open { stream, input: Input::default(), compression: None };
    streams.0 = Box::into_raw(Box::new(open)).cast();
    streams.0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_end(io: *mut Stream) {
    // SAFETY: Every pointer in the list came from `axio_init`, and `axio_end`
    // is the only function that frees one, after it takes it out of the list.
    // The caller of `axio_end` must not use the stream in another thread.
    if unsafe { streams().remove(io) } {
        // SAFETY: `io` was in the list, so it is an `Open` that `axio_init`
        // made with `Box::into_raw`. It is no longer in the list, so nothing
        // else will free it.
        let mut open = unsafe { Box::from_raw(io.cast::<Open>()) };
        let _ = flush(&mut open);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn axio_end_all() {
    loop {
        let first = streams().0;
        if first.is_null() {
            break;
        }
        // SAFETY: `first` was in the list just now, so it is a stream that
        // `axio_init` returned. If another thread ends it first, `axio_end`
        // does not find it and does nothing.
        unsafe { axio_end(first) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_compr(io: *mut Stream, on: c_int) -> c_int {
    // SAFETY: The caller of `axio_compr` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            if on != 0 {
                let compression =
                    open.compression.get_or_insert_with(|| Box::new(Compression::new()));
                open.stream.zptr = ptr::from_mut(&mut **compression).cast();
            }
            Ok(0)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_paclen(io: *mut Stream, length: c_int) -> c_int {
    // SAFETY: The caller of `axio_paclen` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            if !is_packet_length(length) {
                return Err(Errno(libc::EINVAL));
            }
            Ok(std::mem::replace(&mut open.stream.paclen, length))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_eolmode(io: *mut Stream, mode: c_int) -> c_int {
    // SAFETY: The caller of `axio_eolmode` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            if !(EOLMODE_TEXT..=EOLMODE_GW).contains(&mode) {
                return Err(Errno(libc::EINVAL));
            }
            Ok(std::mem::replace(&mut open.stream.eolmode, mode))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_cmpeol(one: *mut Stream, other: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_cmpeol` must pass null or a stream that
    // `axio_init` returned for each. The two may be the same stream, and we
    // only read them.
    let (one, other) = unsafe { (one.as_ref(), other.as_ref()) };
    match one.map(Stream::eol).cmp(&other.map(Stream::eol)) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_tnmode(io: *mut Stream, on: c_int) -> c_int {
    // SAFETY: The caller of `axio_tnmode` must pass what `with` needs.
    unsafe { with(io, |open| Ok(std::mem::replace(&mut open.stream.telnetmode, on))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_tn_do_linemode(io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_tn_do_linemode` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            open.stream.tn_linemode = 1;
            negotiate(open, &DO_LINEMODE)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_tn_will_echo(io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_tn_will_echo` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            open.stream.tn_echo = 1;
            negotiate(open, &WILL_ECHO)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_tn_wont_echo(io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_tn_wont_echo` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            open.stream.tn_echo = 0;
            negotiate(open, &WONT_ECHO)
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_flush(io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_flush` must pass what `with` needs.
    unsafe { with(io, flush) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_putc(value: c_int, io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_putc` must pass what `with` needs.
    unsafe {
        with(io, |open| {
            let character = open.stream.character(value);
            put(open, character)?;
            Ok(match character {
                Character::EndOfLine => value,
                Character::Octet(octet) => c_int::from(octet),
            })
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_puts(text: *const c_char, io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_puts` must pass a `text` that is null or a
    // null-terminated string, and an `io` that `with` accepts. We are done with
    // `text` before we return.
    unsafe {
        let text = memory::string(text);
        with(io, |open| put_text(open, text.ok_or(Errno(libc::EFAULT))?))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn axio_printf(
    io: *mut Stream,
    format: *const c_char,
    arguments: ...
) -> c_int {
    // SAFETY: The caller of `axio_printf` must pass a `format` and the
    // arguments it asks for, as for `printf`, and an `io` that `with` accepts.
    unsafe {
        let text = formatted(format, arguments);
        with(io, |open| put_text(open, &text?))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn axio_getc(io: *mut Stream) -> c_int {
    // SAFETY: The caller of `axio_getc` must pass what `open_of` needs.
    let Some(open) = (unsafe { open_of(io) }) else { return FAILED };
    match next_character(open) {
        Some(character) => open.stream.value(character),
        None => FAILED,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn axio_gets(
    buffer: *mut c_char,
    room: c_int,
    io: *mut Stream,
) -> c_int {
    // SAFETY: The caller of `axio_gets` must pass what `open_of` needs.
    let Some(open) = (unsafe { open_of(io) }) else { return 0 };
    if buffer.is_null() || room < 1 {
        Errno(libc::EINVAL).set();
        return 0;
    }
    let mut count = 0;
    while count < room - 1 {
        match next_character(open) {
            Some(character) if !open.stream.ends_line(character) => {
                // SAFETY: `count` is less than `room - 1`, and the caller of
                // `axio_gets` must pass a buffer of `room` octets.
                unsafe { buffer.add(count as usize).write(open.stream.value(character) as c_char) };
                count += 1;
            }
            Some(_) | None => break,
        }
    }
    // SAFETY: `count` is at most `room - 1`, so this is within the buffer.
    unsafe { buffer.add(count as usize).write(0) };
    count
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn axio_getline(io: *mut Stream) -> *mut c_char {
    // SAFETY: The caller of `axio_getline` must pass what `open_of` needs.
    let Some(open) = (unsafe { open_of(io) }) else { return ptr::null_mut() };
    loop {
        let used = (open.stream.gbuf_usage as usize).min(AXBUFLEN - 1);
        let complete = match next_character(open) {
            Some(character) if open.stream.ends_line(character) => true,
            Some(character) => {
                open.stream.gbuf[used] = open.stream.value(character) as u8;
                open.stream.gbuf_usage = used as c_int + 1;
                if used + 1 < AXBUFLEN - 1 {
                    continue;
                }
                true
            }
            None => used > 0 && !matches!(Errno::last(), Errno(libc::EAGAIN | libc::EINTR)),
        };
        if !complete {
            return ptr::null_mut();
        }
        let length = open.stream.gbuf_usage as usize;
        open.stream.gbuf[length.min(AXBUFLEN - 1)] = 0;
        open.stream.gbuf_usage = 0;
        return open.stream.gbuf.as_mut_ptr().cast();
    }
}

impl Stream {
    fn unread(&self) -> &[u8] {
        let start = usize::try_from(self.iptr).unwrap_or(AXBUFLEN);
        let end = usize::try_from(self.size).unwrap_or(0);
        self.ibuf.get(start..end).unwrap_or_default()
    }
}

impl Streams {
    unsafe fn remove(&mut self, io: *mut Stream) -> bool {
        let mut link = &raw mut self.0;
        // SAFETY: `link` points to the head of the list or to the `next` of a
        // stream in it. The caller of `remove` promises that every stream in
        // the list is still allocated, and the list ends with null.
        unsafe {
            while !(*link).is_null() {
                if *link == io {
                    *link = (*io).next;
                    return true;
                }
                link = &raw mut (**link).next;
            }
        }
        false
    }
}

fn streams() -> MutexGuard<'static, Streams> {
    STREAMS.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe fn open_of<'a>(io: *mut Stream) -> Option<&'a mut Open> {
    // SAFETY: The caller of `open_of` promises that `io` is null or came from
    // `axio_init` and has not been ended, so it is an `Open`, whose first field
    // is the `Stream`. It also promises that no other thread uses the stream
    // until the function the program called returns.
    let open = unsafe { io.cast::<Open>().as_mut() };
    if open.is_none() {
        Errno(libc::EFAULT).set();
    }
    open
}

unsafe fn with(io: *mut Stream, call: impl FnOnce(&mut Open) -> Result<c_int, Errno>) -> c_int {
    // SAFETY: The caller of `with` makes the promises that the caller of
    // `open_of` does.
    match unsafe { open_of(io) } {
        Some(open) => returned(call(open)),
        None => FAILED,
    }
}

fn next_character(open: &mut Open) -> Option<Character> {
    loop {
        if let Some(character) = open.input.next() {
            return Some(character);
        }
        match next_octet(open) {
            Ok(Some(octet)) => {
                if let Some(request) = open.input.hear(octet, &open.stream.ends()) {
                    let answer = request.answer(&mut open.stream);
                    send_answer(open, &answer);
                }
            }
            Ok(None) => {
                open.input.end(&open.stream.ends());
                let last = open.input.next();
                if last.is_none() {
                    Errno(libc::ENOTCONN).set();
                }
                return last;
            }
            Err(errno) => {
                errno.set();
                return None;
            }
        }
    }
}

fn next_octet(open: &mut Open) -> Result<Option<u8>, Errno> {
    loop {
        let mut unread = open.stream.unread();
        let octet = match &mut open.compression {
            Some(compression) => compression.next(&mut unread),
            None => Ok(unread.split_off_first().copied()),
        };
        open.stream.iptr = open.stream.size - unread.len() as c_int;
        if let Some(octet) = octet? {
            return Ok(Some(octet));
        }
        if !receive(&mut open.stream)? {
            return Ok(None);
        }
    }
}

fn receive(stream: &mut Stream) -> Result<bool, Errno> {
    // SAFETY: `ibuf` is an array of `AXBUFLEN` octets that we have borrowed
    // mutably. If the thread is cancelled in `read`, the unwinding crosses only
    // frames of functions that hold no value with a destructor.
    let received = unsafe { read(stream.ifd, stream.ibuf.as_mut_ptr().cast(), AXBUFLEN) };
    if received < 0 {
        return Err(Errno::last());
    }
    stream.iptr = 0;
    stream.size = received as c_int;
    Ok(received > 0)
}

fn send_answer(open: &mut Open, answer: &[u8]) {
    if !answer.is_empty() {
        preserving_errno(|| {
            let _ = write(open, answer).and_then(|()| flush(open));
        });
    }
}

fn negotiate(open: &mut Open, request: &[u8]) -> Result<c_int, Errno> {
    if open.stream.telnetmode != 0 {
        write(open, request)?;
    }
    Ok(0)
}

fn put_text(open: &mut Open, text: &[u8]) -> Result<c_int, Errno> {
    for &octet in text {
        put(open, open.stream.character(octet.into()))?;
    }
    Ok(text.len() as c_int)
}

fn put(open: &mut Open, character: Character) -> Result<(), Errno> {
    match character {
        Character::EndOfLine => {
            let eol = open.stream.eol;
            write(open, octets(&eol))
        }
        Character::Octet(IAC) if open.stream.telnetmode != 0 => write(open, &[IAC, IAC]),
        Character::Octet(octet) => write(open, &[octet]),
    }
}

fn write(open: &mut Open, text: &[u8]) -> Result<(), Errno> {
    match &mut open.compression {
        Some(compression) => {
            compression.check()?;
            fill_packets_from(compression, &mut open.stream)?;
            compression.write(text)?;
        }
        None => {
            fill_packets(&mut open.stream, text)?;
        }
    }
    Ok(())
}

fn flush(open: &mut Open) -> Result<c_int, Errno> {
    let mut sent = 0;
    if let Some(compression) = &mut open.compression {
        compression.flush()?;
        sent += fill_packets_from(compression, &mut open.stream)?;
    }
    sent += send_packets(&mut open.stream)?;
    Ok(sent)
}

fn fill_packets_from(compression: &mut Compression, stream: &mut Stream) -> Result<c_int, Errno> {
    let mut sent = 0;
    while let Some(&octet) = compression.output.front() {
        sent += fill_packets(stream, &[octet])?;
        compression.output.pop_front();
    }
    Ok(sent)
}

fn fill_packets(stream: &mut Stream, octets: &[u8]) -> Result<c_int, Errno> {
    let mut sent = 0;
    for &octet in octets {
        if stream.optr >= stream.paclen {
            sent += send_packets(stream)?;
        }
        stream.obuf[stream.optr as usize] = octet;
        stream.optr += 1;
    }
    Ok(sent)
}

fn send_packets(stream: &mut Stream) -> Result<c_int, Errno> {
    let mut total = 0;
    while stream.optr > 0 {
        let waiting = stream.optr as usize;
        let packet = waiting.min(stream.paclen as usize);
        let written = kernel::write(stream.ofd, &stream.obuf[..packet]);
        let written = usize::try_from(written).map_err(|_| Errno::last())?;
        if written == 0 {
            break;
        }
        stream.obuf.copy_within(written..waiting, 0);
        stream.optr -= written as c_int;
        total += written as c_int;
    }
    Ok(total)
}

impl From<Failure> for Errno {
    fn from(failure: Failure) -> Self {
        Self(failure.errno())
    }
}

unsafe fn formatted(format: *const c_char, arguments: VaList<'_>) -> Result<Vec<u8>, Errno> {
    if format.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: The caller of `formatted` promises that `format` is a
    // null-terminated string and that `arguments` are what it asks for. With no
    // room `vsnprintf` writes nothing and returns the length. It uses up the
    // copy of the arguments we give it and leaves the original.
    let length = unsafe { vsnprintf(ptr::null_mut(), 0, format, arguments.clone()) };
    let length = usize::try_from(length).map_err(|_| Errno::last())?;
    let mut text = vec![0; length + 1];
    // SAFETY: As above, and `text` has the room we say it has.
    let written = unsafe { vsnprintf(text.as_mut_ptr().cast(), text.len(), format, arguments) };
    text.truncate(usize::try_from(written).map_err(|_| Errno::last())?.min(length));
    Ok(text)
}
