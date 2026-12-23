// SPDX-License-Identifier: ISC

use std::ptr;

use libc::{
    c_char, c_int, c_long, c_uint, c_ulong, c_void, iovec, mmsghdr, mode_t, msghdr, off_t, pollfd,
    sigset_t, size_t, sockaddr, socklen_t, ssize_t, timespec,
};

pub(crate) const UIO_MAXIOV: usize = libc::UIO_MAXIOV as usize;

#[cfg(target_env = "gnu")]
unsafe extern "C-unwind" {
    fn __read(fd: c_int, buffer: *mut c_void, length: size_t) -> ssize_t;
    fn __open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn __open64(path: *const c_char, flags: c_int, ...) -> c_int;
    fn __connect(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int;
}

pub(crate) struct Descriptor(c_int);

impl Descriptor {
    pub(crate) fn new(fd: c_int) -> Self {
        Self(fd)
    }

    pub(crate) fn raw(&self) -> c_int {
        self.0
    }

    pub(crate) fn into_raw(self) -> c_int {
        self.0
    }

    pub(crate) fn close(self) {
        // SAFETY: `close` takes no pointer. `self` owns the descriptor, since
        // `new` is given only descriptors that were just made for us or sent to
        // us, and both `close` and `into_raw` consume the `Descriptor`.
        unsafe { libc::syscall(libc::SYS_close, c_long::from(self.0)) };
    }
}

pub(crate) fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int {
    // SAFETY: `socket` takes three integers and no pointer. `syscall` reads
    // each argument as a full register, so we widen them to `c_long`.
    unsafe {
        libc::syscall(
            libc::SYS_socket,
            c_long::from(domain),
            c_long::from(kind),
            c_long::from(protocol),
        ) as c_int
    }
}

pub(crate) unsafe fn bind(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int {
    // SAFETY: The caller of `bind` promises that `address` is valid for reads
    // of `length` octets, and the system call reads no more than that.
    unsafe {
        libc::syscall(libc::SYS_bind, c_long::from(fd), address, c_long::from(length)) as c_int
    }
}

#[cfg(target_env = "gnu")]
pub(crate) unsafe fn connect(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int {
    // SAFETY: glibc exports `__connect` as a second name for `connect`, so it
    // has the type we declared. The caller promises that `address` is valid for
    // reads of `length` octets. It is a cancellation point, and cancelling the
    // thread unwinds its stack from inside the call. We declared the function
    // `extern "C-unwind"`, as is every function of ours that a program calls to
    // get here, so the unwinding may cross them. None of our frames holds a
    // value with a destructor while the call blocks, so the unwinding skips
    // none.
    unsafe { __connect(fd, address, length) }
}

#[cfg(not(target_env = "gnu"))]
pub(crate) unsafe fn connect(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int {
    // SAFETY: The caller of `connect` promises what the caller of
    // `connect_without_cancellation` must, and we pass its arguments on
    // unchanged.
    unsafe { connect_without_cancellation(fd, address, length) }
}

pub(crate) unsafe fn connect_without_cancellation(
    fd: c_int,
    address: *const sockaddr,
    length: socklen_t,
) -> c_int {
    // SAFETY: The caller of `connect_without_cancellation` promises that
    // `address` is valid for reads of `length` octets, and the system call
    // reads no more than that.
    unsafe {
        libc::syscall(libc::SYS_connect, c_long::from(fd), address, c_long::from(length)) as c_int
    }
}

pub(crate) fn listen(fd: c_int, backlog: c_int) -> c_int {
    // SAFETY: `listen` takes two integers and no pointer.
    unsafe { libc::syscall(libc::SYS_listen, c_long::from(fd), c_long::from(backlog)) as c_int }
}

pub(crate) unsafe fn accept4(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
    flags: c_int,
) -> c_int {
    // SAFETY: The caller of `accept4` promises that `address` is null, or that
    // `length` points to the number of octets `address` is valid for. The
    // kernel writes no more than that many, and then writes the address's
    // length to `length`.
    unsafe {
        libc::syscall(libc::SYS_accept4, c_long::from(fd), address, length, c_long::from(flags))
            as c_int
    }
}

pub(crate) unsafe fn getsockname(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    // SAFETY: The caller of `getsockname` promises that `length` points to the
    // number of octets `address` is valid for, and the kernel writes no more
    // than that many.
    unsafe { libc::syscall(libc::SYS_getsockname, c_long::from(fd), address, length) as c_int }
}

pub(crate) unsafe fn getpeername(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    // SAFETY: The caller of `getpeername` promises that `length` points to the
    // number of octets `address` is valid for, and the kernel writes no more
    // than that many.
    unsafe { libc::syscall(libc::SYS_getpeername, c_long::from(fd), address, length) as c_int }
}

pub(crate) unsafe fn setsockopt(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *const c_void,
    length: socklen_t,
) -> c_int {
    // SAFETY: The caller of `setsockopt` promises that `value` is valid for
    // reads of `length` octets, and the kernel only reads them.
    unsafe {
        libc::syscall(
            libc::SYS_setsockopt,
            c_long::from(fd),
            c_long::from(level),
            c_long::from(name),
            value,
            c_long::from(length),
        ) as c_int
    }
}

pub(crate) unsafe fn getsockopt(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *mut c_void,
    length: *mut socklen_t,
) -> c_int {
    // SAFETY: The caller of `getsockopt` promises that `length` points to the
    // number of octets `value` is valid for, and the kernel writes no more than
    // that many.
    unsafe {
        libc::syscall(
            libc::SYS_getsockopt,
            c_long::from(fd),
            c_long::from(level),
            c_long::from(name),
            value,
            length,
        ) as c_int
    }
}

pub(crate) fn shutdown(fd: c_int, how: c_int) -> c_int {
    // SAFETY: `shutdown` takes two integers and no pointer.
    unsafe { libc::syscall(libc::SYS_shutdown, c_long::from(fd), c_long::from(how)) as c_int }
}

pub(crate) fn send(fd: c_int, data: &[u8], flags: c_int) -> ssize_t {
    // SAFETY: `data` is a slice, so it is valid for reads of its own length,
    // and `sendto` only reads it. The null address has a length of 0.
    unsafe {
        libc::syscall(
            libc::SYS_sendto,
            c_long::from(fd),
            data.as_ptr(),
            data.len(),
            c_long::from(flags),
            ptr::null::<sockaddr>(),
            c_long::from(0),
        ) as ssize_t
    }
}

pub(crate) unsafe fn sendto(
    fd: c_int,
    data: *const c_void,
    length: size_t,
    flags: c_int,
    address: *const sockaddr,
    address_length: socklen_t,
) -> ssize_t {
    // SAFETY: The caller of `sendto` promises that `data` and `address` are
    // valid for reads of the lengths passed with them, and the kernel only
    // reads them.
    unsafe {
        libc::syscall(
            libc::SYS_sendto,
            c_long::from(fd),
            data,
            length,
            c_long::from(flags),
            address,
            c_long::from(address_length),
        ) as ssize_t
    }
}

pub(crate) unsafe fn recvfrom(
    fd: c_int,
    data: *mut c_void,
    length: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> ssize_t {
    // SAFETY: The caller of `recvfrom` promises that `data` is valid for writes
    // of `length` octets, and that `address` is null or valid for writes of
    // `*address_length` octets. The kernel writes no more than that to either.
    unsafe {
        libc::syscall(
            libc::SYS_recvfrom,
            c_long::from(fd),
            data,
            length,
            c_long::from(flags),
            address,
            address_length,
        ) as ssize_t
    }
}

pub(crate) unsafe fn sendmmsg(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
) -> c_int {
    // SAFETY: The caller of `sendmmsg` promises `count` valid `mmsghdr`
    // structures at `messages`. The kernel reads what they name and writes only
    // `msg_len` in each.
    unsafe {
        libc::syscall(
            libc::SYS_sendmmsg,
            c_long::from(fd),
            messages,
            c_long::from(count),
            c_long::from(flags),
        ) as c_int
    }
}

pub(crate) unsafe fn recvmmsg(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
    timeout: *mut timespec,
) -> c_int {
    // SAFETY: The caller of `recvmmsg` promises `count` valid `mmsghdr`
    // structures at `messages`, whose buffers the kernel may write, and a
    // `timeout` that is null or valid for reads and writes.
    unsafe {
        libc::syscall(
            libc::SYS_recvmmsg,
            c_long::from(fd),
            messages,
            c_long::from(count),
            c_long::from(flags),
            timeout,
        ) as c_int
    }
}

#[cfg(target_env = "gnu")]
pub(crate) unsafe fn read(fd: c_int, buffer: *mut c_void, length: size_t) -> ssize_t {
    // SAFETY: glibc exports `__read` as a second name for `read`, so it has the
    // type we declared. The caller promises that `buffer` is valid for writes
    // of `length` octets. It is a cancellation point, and cancelling the thread
    // unwinds its stack from inside the call. We declared the function `extern
    // "C-unwind"`, as is every function of ours that a program calls to get
    // here, so the unwinding may cross them. None of our frames holds a value
    // with a destructor while the call blocks, so the unwinding skips none.
    unsafe { __read(fd, buffer, length) }
}

#[cfg(not(target_env = "gnu"))]
pub(crate) unsafe fn read(fd: c_int, buffer: *mut c_void, length: size_t) -> ssize_t {
    // SAFETY: The caller of `read` promises that `buffer` is valid for writes
    // of `length` octets, and the kernel writes no more than that.
    unsafe { libc::syscall(libc::SYS_read, c_long::from(fd), buffer, length) as ssize_t }
}

pub(crate) unsafe fn readv(fd: c_int, buffers: *const iovec, count: c_int) -> ssize_t {
    // SAFETY: The caller of `readv` promises `count` valid `iovec` structures
    // at `buffers`, each naming memory that the kernel may write.
    unsafe {
        libc::syscall(libc::SYS_readv, c_long::from(fd), buffers, c_long::from(count)) as ssize_t
    }
}

pub(crate) fn pread(fd: c_int, buffer: &mut [u8], offset: off_t) -> ssize_t {
    // SAFETY: `buffer` is a mutable slice, so it is valid for writes of its own
    // length, and the kernel writes no more than that.
    unsafe {
        libc::syscall(
            libc::SYS_pread64,
            c_long::from(fd),
            buffer.as_mut_ptr(),
            buffer.len(),
            offset,
        ) as ssize_t
    }
}

pub(crate) fn write(fd: c_int, data: &[u8]) -> ssize_t {
    // SAFETY: `data` is a slice, so it is valid for reads of its own length,
    // and the kernel only reads it.
    unsafe {
        libc::syscall(libc::SYS_write, c_long::from(fd), data.as_ptr(), data.len()) as ssize_t
    }
}

pub(crate) unsafe fn sendmsg(fd: c_int, message: *const msghdr, flags: c_int) -> ssize_t {
    // SAFETY: The caller of `sendmsg` promises that `message` is a valid
    // `msghdr` that names memory valid for reads, and the kernel only reads.
    unsafe {
        libc::syscall(libc::SYS_sendmsg, c_long::from(fd), message, c_long::from(flags)) as ssize_t
    }
}

pub(crate) unsafe fn recvmsg(fd: c_int, message: *mut msghdr, flags: c_int) -> ssize_t {
    // SAFETY: The caller of `recvmsg` promises that `message` is a valid
    // `msghdr` that we may write, naming buffers that the kernel may write.
    unsafe {
        libc::syscall(libc::SYS_recvmsg, c_long::from(fd), message, c_long::from(flags)) as ssize_t
    }
}

pub(crate) fn ppoll(descriptors: &mut [pollfd], left: Option<&mut timespec>) -> c_int {
    // SAFETY: `descriptors` is a mutable slice, passed with its own length, and
    // `left` is null or comes from a mutable reference. The signal mask is
    // null, so its size is not used.
    unsafe {
        libc::syscall(
            libc::SYS_ppoll,
            descriptors.as_mut_ptr(),
            descriptors.len() as c_ulong,
            left.map_or(ptr::null_mut(), ptr::from_mut),
            ptr::null::<sigset_t>(),
            0 as size_t,
        ) as c_int
    }
}

pub(crate) fn status_flags(fd: c_int) -> c_int {
    // SAFETY: `F_GETFL` takes no argument, and the kernel ignores the zero.
    unsafe { fcntl(fd, libc::F_GETFL, 0) }
}

pub(crate) fn set_status_flags(fd: c_int, flags: c_int) -> c_int {
    // SAFETY: `F_SETFL` takes an integer.
    unsafe { fcntl(fd, libc::F_SETFL, flags) }
}

unsafe fn fcntl(fd: c_int, command: c_int, argument: c_int) -> c_int {
    // SAFETY: The caller of `fcntl` promises that `command` takes an integer or
    // nothing, so the kernel does not use `argument` as a pointer.
    unsafe {
        libc::syscall(
            libc::SYS_fcntl,
            c_long::from(fd),
            c_long::from(command),
            c_long::from(argument),
        ) as c_int
    }
}

pub(crate) unsafe fn ioctl(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    // SAFETY: The caller of `ioctl` promises that `argument` is what `request`
    // takes on the socket `fd`. We pass it to the kernel unchanged.
    unsafe { libc::syscall(libc::SYS_ioctl, c_long::from(fd), request, argument) as c_int }
}

#[cfg(target_env = "gnu")]
pub(crate) unsafe fn open(path: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    // SAFETY: glibc exports `__open` as a second name for `open`, so it has the
    // type we declared. The caller promises that `path` is a null-terminated
    // string. It is a cancellation point, and cancelling the thread unwinds its
    // stack from inside the call. We declared the function `extern "C-unwind"`,
    // as is every function of ours that a program calls to get here, so the
    // unwinding may cross them. None of our frames holds a value with a
    // destructor while the call blocks, so the unwinding skips none.
    unsafe { __open(path, flags, mode) }
}

#[cfg(not(target_env = "gnu"))]
pub(crate) unsafe fn open(path: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    // SAFETY: The caller of `open` promises that `path` is a null-terminated
    // string, which is what `openat` needs.
    unsafe { openat(libc::AT_FDCWD, path, flags, mode) }
}

#[cfg(target_env = "gnu")]
pub(crate) unsafe fn open64(path: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    // SAFETY: glibc exports `__open64` as a second name for `open64`, so it has
    // the type we declared. The caller promises that `path` is a
    // null-terminated string. It is a cancellation point, and cancelling the
    // thread unwinds its stack from inside the call. We declared the function
    // `extern "C-unwind"`, as is every function of ours that a program calls to
    // get here, so the unwinding may cross them. None of our frames holds a
    // value with a destructor while the call blocks, so the unwinding skips
    // none.
    unsafe { __open64(path, flags, mode) }
}

#[cfg(not(target_env = "gnu"))]
pub(crate) unsafe fn open64(path: *const c_char, flags: c_int, mode: mode_t) -> c_int {
    // SAFETY: The caller of `open64` promises that `path` is a null-terminated
    // string, which is what `openat` needs.
    unsafe { openat(libc::AT_FDCWD, path, flags, mode) }
}

pub(crate) unsafe fn openat(
    directory: c_int,
    path: *const c_char,
    flags: c_int,
    mode: mode_t,
) -> c_int {
    // SAFETY: The caller of `openat` promises that `path` is a null-terminated
    // string, and the kernel only reads it.
    unsafe {
        libc::syscall(
            libc::SYS_openat,
            c_long::from(directory),
            path,
            c_long::from(flags),
            c_long::from(mode),
        ) as c_int
    }
}

#[cfg(target_env = "gnu")]
pub(crate) unsafe fn fopen(path: *const c_char, mode: *const c_char) -> *mut libc::FILE {
    unsafe extern "C-unwind" {
        fn _IO_fopen(path: *const c_char, mode: *const c_char) -> *mut libc::FILE;
    }
    // SAFETY: glibc exports `_IO_fopen` as a second name for `fopen`, so it has
    // the type we declared. The caller promises that `path` and `mode` are
    // null-terminated strings. The open it makes is a cancellation point, and
    // cancelling the thread unwinds its stack from inside the call. We declared
    // the function `extern "C-unwind"`, as is every function of ours that a
    // program calls to get here, so the unwinding may cross them. None of our
    // frames holds a value with a destructor while the call blocks, so the
    // unwinding skips none.
    unsafe { _IO_fopen(path, mode) }
}

pub(crate) fn map(length: usize) -> Option<*mut u8> {
    // SAFETY: The null address and the flags ask for new memory at an address
    // the kernel chooses, so the call changes no memory that is in use.
    let start = unsafe {
        libc::syscall(
            libc::SYS_mmap,
            ptr::null::<c_void>(),
            length,
            c_long::from(libc::PROT_READ | libc::PROT_WRITE),
            c_long::from(libc::MAP_PRIVATE | libc::MAP_ANONYMOUS),
            c_long::from(-1),
            0 as off_t,
        )
    };
    if start == -1 { None } else { Some(ptr::with_exposed_provenance_mut(start as usize)) }
}

pub(crate) unsafe fn unmap(start: *mut u8, length: usize) {
    // SAFETY: The caller of `unmap` promises that `map` returned `start` for
    // `length` octets, and that nothing uses them any more.
    unsafe { libc::syscall(libc::SYS_munmap, start, length) };
}
