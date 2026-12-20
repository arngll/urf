# librax25

The C library that gives a program written for Linux's AX.25, NET/ROM
and ROSE sockets those sockets without the kernel, by asking
[lsockemud](../lsockemud) for them.  It is written in Rust and built as
a shared object, `librax25.so`, and a static archive, `librax25.a`,
that link with a C program; the library's name is `rax25`.

librax25 defines the C library's `socket`, `bind`, `connect`,
`setsockopt`, `ioctl`, `open`, `fopen` and the other functions a
program calls to reach the kernel's implementation, as
[the design](../docs/lsockemud/design/linux-sockets.md) lists them.
Each decides first whether the call is about one of lsockemud's
sockets or files, and then either asks lsockemud or makes the real
call.  A socket of lsockemud's is a Unix-domain socket bound to a name
that says its family and type, so `getsockname` on a descriptor tells
whether it is one, in any process that holds it.  The library keeps no
table and no state, and a descriptor inherited across `fork` and
`exec`, or passed from another process, works as it did with the
kernel.  For a call about one of its sockets, librax25 opens a
connection to lsockemud's service socket, sends one request with the
socket attached, reads the reply and closes the connection; the reply
is the call's result or its `errno`.  Every real call is made with the
C library's `syscall`, since the library has replaced the functions
that would otherwise make it, so a call that is not lsockemud's leaves
`errno` as the C library would have.  `read`, `write`, `close`,
`poll` and the other calls on a connected socket are not defined: they
act on the descriptor as it is.

`wire`, the crate `rax25-wire`, holds the messages librax25 and
lsockemud exchange and the names of lsockemud's sockets, read from
bytes and written as them.  It is a crate of its own because lsockemud
cannot depend on librax25: a program that linked the library would
have its own `socket` and the rest replaced.

## Using it

A program uses librax25 in one of three ways, with no change to its
source.  It may be linked with the library ahead of the C library,
started with the library preloaded, or linked statically with the
archive:

```sh
cc -o program program.c -L/path/to/lib -lrax25
LD_PRELOAD=/path/to/lib/librax25.so program
cc -static -o program program.c /path/to/lib/librax25.a
```

The library finds lsockemud at `/run/lsockemud/lsockemud.sock`, or at
the path in the environment variable `RAX25_SOCKET`.  When lsockemud
is not running, `socket()` for one of its families fails with
`EAFNOSUPPORT`, as it did on a kernel without the family, and any
other call on one of its sockets fails with `ENOTCONN`.

The supported targets are x86-64, AArch64 and RISC-V 64 Linux, with
glibc or musl.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
cargo build --release -p librax25
tools/test.sh -p librax25 -p rax25-wire
tools/lint.sh -p librax25 -p rax25-wire
```

The build leaves `librax25.so` and `librax25.a` in `target/release`.
The tests under `tests/programs` compile the C programs in `tests/c`
with the system's `cc`, link each with the library, preload it or
link it statically, and run it against a scripted lsockemud or
against lsockemud itself on packetd's test double, checking every
result and `errno` the program sees.

## License

ISC.  See `LICENSE`.
