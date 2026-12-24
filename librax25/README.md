# librax25

librax25 is a C library that lets programs written for Linux's AX.25,
NET/ROM and ROSE sockets run on a system whose kernel does not
implement those protocols.  The programs do not need to be changed.
The library forwards their socket calls to [lsockemud](../lsockemud), a
daemon that provides the sockets.  lsockemud in turn is a client of
[packetd](../packetd), the daemon that implements the protocols and
speaks them on the station's radio ports.

The library is written in Rust.  It builds as a shared object,
`librax25.so`, and as a static archive, `librax25.a`.  A C program
links with either one as `-lrax25`.

## How it works

librax25 defines its own versions of the C library functions that a
program uses to reach the kernel's AX.25, NET/ROM and ROSE code:
`socket`, `bind`, `connect`, `setsockopt`, `ioctl`, `open`, `fopen`
and others.  [The design](../docs/lsockemud/design/linux-sockets.md)
lists all of them.  Each function first checks whether the call is
about one of lsockemud's sockets, or about one of the files under
`/proc/net` and `/proc/sys/net` that lsockemud serves in the kernel's
place.  If it is, the library asks lsockemud to carry out the call.  If
it is not, the library makes the ordinary system call.

Each socket that lsockemud provides is a Unix-domain socket, bound to
a name that records its family and type.  To find out whether a
descriptor is one of these sockets, the library calls `getsockname` on
it and looks at the name.  The library therefore keeps no table of
descriptors and no other state, so a descriptor that a process inherits
across `fork` and `exec`, or receives from another process, works the
same way it did with the kernel.

To carry out a call on one of lsockemud's sockets, librax25 connects
to lsockemud's service socket, sends one request with the descriptor
attached, reads the reply and closes the connection.  The reply holds
either the call's result or the `errno` value it failed with.
When a signal arrives during a blocking `connect`, librax25 sends a
second message on the same connection to say that the program has
stopped waiting, and lsockemud then replies at once.

librax25 cannot use the C library's wrapper functions to make an
ordinary system call, because it has replaced them.  It calls the C
library's `syscall` function instead, which sets `errno` the same way
the wrappers do.  It can call the C library's signal functions, such as
`pthread_sigmask` and `sigaction`, because it does not replace them.  It
has to, because the C library reserves some signals for its own use, and
only these functions leave those signals alone.

librax25 does not define `write`, `close`, `poll` or `select`.  Those
calls go straight to the kernel and operate on the Unix-domain socket.
It does define `read` and the other functions that receive data.  They
make the ordinary system call first, and ask lsockemud only for what the
Unix-domain socket cannot tell the program, such as the sender's address
or the error that ended a connection.

librax25 also defines the functions of libax25, the library that
programs for Linux's AX.25 sockets use to read callsigns, the station's
port files and the kernel's tables, so that such a program does not need
libax25.  [Their design](../docs/lsockemud/design/libax25-api.md) says
which functions are left out, chiefly those that reach an AGWPE server or
a WAMPES node, and how the others differ from libax25's.  The headers
that declare these functions are in `include/netax25`.  cbindgen
generates them from the Rust source, and the design says how to
regenerate them.

The `wire` directory holds a second crate, `rax25-wire`.  It defines
the messages that librax25 and lsockemud exchange and the names that
lsockemud gives its sockets, along with the code that encodes and
decodes them.  It is a separate crate because lsockemud cannot depend
on librax25: linking librax25 into lsockemud would replace lsockemud's
own `socket`, `bind` and the other functions the library defines.

## Using it

A program can use librax25 in three ways, and none of them needs a
change to its source.  You can link the program with the library ahead
of the C library, preload the library when the program starts, or link
the program statically with the archive:

```sh
cc -o program program.c -L/path/to/lib -lrax25
LD_PRELOAD=/path/to/lib/librax25.so program
cc -static -o program program.c /path/to/lib/librax25.a
```

A program that calls libax25's functions also needs their headers, and
its build usually asks for libraries named `libax25` and `libax25io`.
`install.sh` installs the library, aliases with those names and the
headers under a prefix:

```sh
librax25/install.sh target/release/librax25.so /usr/local
```

[Building a program from source](../docs/lsockemud/design/libax25-api.md#building-a-program-from-source)
says which flags to give the program's build.  No libax25 need be
installed.

The library looks for lsockemud's service socket at
`/run/lsockemud/lsockemud.sock`.  Set the environment variable
`RAX25_SOCKET` to use a different path.  A program that the kernel
starts setuid, setgid or with file capabilities ignores the variable, as
glibc's `secure_getenv` would, so that whoever starts it cannot point it
at another daemon.

librax25's versions of libax25's functions read the port files, such as
`axports`, in `/etc/ax25`.  Set `RAX25_CONFIG_DIRECTORY` to use another
directory.  The same programs ignore it.

When lsockemud is not running, `socket()` for one of its families fails
with `EAFNOSUPPORT`, as it did on a kernel built without that family.
Any other call that the library forwards to lsockemud fails with
`ENOTCONN`.

The supported targets are x86-64, AArch64 and RISC-V 64 Linux, with
glibc or musl.

## Building and testing

The tools print JSON.  They exit with 0 when the check is clean and 2
when it is blocked.

```sh
cargo build --release -p librax25
tools/test.sh -p librax25 -p rax25-wire
tools/lint.sh -p librax25 -p rax25-wire
```

The build leaves `librax25.so` and `librax25.a` in `target/release`.

The tests that run C programs are in the package `interop`, and
`tools/interop.sh ours` runs them.  Those under
`interop/tests/ours/librax25/programs` compile the C programs in
`interop/src/librax25/c` with the system's `cc`, and one test runs
`cbindgen` to check that the headers match the source.  A test links its
program with the library, preloads the library, or links the program
statically.  It then runs the program and checks every result and
`errno` value that the program sees.  The program talks either to a
scripted stand-in for lsockemud, or to lsockemud itself connected to a
test double of packetd.

## License

ISC.  See `LICENSE`.
