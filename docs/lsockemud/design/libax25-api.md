# The functions of libax25 in librax25

## Problem

A program written for Linux's AX.25 sockets usually needs two things
that the C library does not give it.  One is the sockets themselves,
which librax25 provides by asking lsockemud
([linux-sockets](linux-sockets.md)).  The other is `libax25`, a library
of functions that turn a callsign into the octets of an AX.25 address
and back, read the station's port files, read the kernel's tables under
`/proc/net`, and do a few chores of a daemon.  Nearly every program in
ax25-apps, ax25-tools and FPAC calls some of them.

`libax25` is licensed under the LGPL.  This workspace is licensed under
ISC, and a station that has librax25 should not need a second library
to run those programs.  librax25 therefore implements the functions of
`libax25` as well, in Rust, under the same names and with the same
binary interface, and has headers of its own that declare them.  A
program can therefore be compiled and linked on a machine where no
`libax25` is installed.  A program built against `libax25`'s headers can
be linked with librax25 as well.  A program already linked with
`libax25.so` gets librax25's functions when librax25 is preloaded,
because the dynamic linker takes the first definition it finds.

## What is provided

The interface is the set of functions that `libax25`'s installed headers
declare.  They fall into groups by what they are about, and librax25
has every group:

| Group | Declared in | In librax25 |
|---|---|---|
| Addresses | `axlib.h` | yes |
| AX.25 ports | `axconfig.h` | yes |
| NET/ROM ports | `nrconfig.h` | yes |
| ROSE ports | `rsconfig.h` | yes |
| The kernel's tables | `procutils.h` | yes |
| Daemons, serial lines and the loop port | `daemon.h`, `ttyutils.h`, `axcommon.h` | yes |
| The monitor | `axmon.h` | yes, for the kernel's packet socket |
| Buffered input and output | `ax25io.h` | yes |

A program can use the two libraries together, so a group must be whole.
Suppose librax25 had `ax25_config_load_ports` and not
`ax25_config_get_addr`.  A program linked with `libax25` and started with
librax25 preloaded would load the ports into librax25's table and then
ask `libax25`, whose own table would still be empty.

Some of what the headers and manual pages mention is left out:

- The functions of `agwpe.h`, `agwpe_client.h`, `agwpe_config.h` and
  `wampes_client.h`, which reach an AGWPE server or a WAMPES node
  without the kernel's sockets.  packetd takes the place of both.  The
  headers themselves are there, empty.
- `libax25_version`, which `axlib.h` declares and the built library does
  not define.  No program can have been linked with it.
- Functions that the built library exports and no installed header
  declares, and functions that a manual page describes and neither the
  headers nor the library have, such as `nr_config_get_window` and
  `rs_config_ports_file`.

`ax25_port_info` and `ax25_port_number` stay, although part of what they
report is about the backends that are left out.  They answer as
`libax25` does on a machine where neither backend is configured: a port
is the kernel's or nobody's, and no port has an AGWPE number.
`ax25common_config_load` and `ax25common_default_config` stay for the
same reason.  They read `ax25common.conf`, which says where `ax25netd`,
`libax25`'s AGWPE server, listens for local programs.  Nothing in this
workspace uses what they read.

The monitor of `axmon.h` can have three sources of frames: the kernel's
packet socket, `ax25netd` and a WAMPES node.  librax25 opens the first
alone, which lsockemud serves.  `axmon_open` therefore gives a program
one source or none, the mask of `axmon_open_mask` has no effect, as the
header says of a packet socket, and `axmon_framed` always answers 0.

`axio_compr` turns on compression of a stream, in both directions, until
the stream is ended.  Each direction is then one zlib stream (RFC 1950)
that never ends.  Text is translated first and compressed after, at the
highest level, and the packet length counts compressed octets.
`axio_flush` does a partial flush of the compressor before it sends the
packets, so that the far end can read everything written so far.  Once
either direction has failed, every later read, write and flush of the
stream fails with the same `errno`, which is one of the `ZERR_`
constants of `ax25io.h`.

## Provenance

Nothing of `libax25`'s code may be in librax25.  The functions are
written by someone who has not read its source, from three things:

- the headers `libax25` installs, for the names, the signatures, the
  layout of structures and the values of constants;
- its manual pages, for what each function promises;
- the built library, used as a black box.  A C program of ours calls its
  functions and records what they return, what they write to the
  caller's buffers, the value of `errno`, and whether they write a
  message.

The built library is neither disassembled nor searched for strings.
None of the headers' text is copied.  The types, constants and functions
are declared again in Rust from the facts of the interface, and
[librax25's own headers](#headers) are generated from those
declarations.  A message is its author's expression, so librax25 writes
its own words wherever `libax25` writes a message, and the tests check
only that something was written.

## Structure

### Modules

Each function has two parts.  The shell is the exported C function.  It
turns the caller's pointers into Rust values, calls the core, and writes
the result back.  The core knows nothing of C's pointers or of files,
and is what the unit tests and the property tests exercise.  It is safe
Rust but for one cast in `field`, from C characters to octets.

- `ax25` and `rose` are the core of the address functions.  `ax25` has
  the seven-octet address, its reading from text and its text, the
  comparison of two addresses, and the path of a destination and up to
  eight digipeaters.  `rose` has the five-octet ROSE address, which it
  reads from ten digits, skipping any hyphens, as every program of the
  station does: `3100-123456` is `3100123456`.
- `address` is the shell over both.
- `ports` is the core of the port files.  A `Table` is what one file
  says, with each port matched to its interface.  What AX.25, NET/ROM
  and ROSE have in common, which is nearly everything, is written once.
  What differs is described by the trait `Protocol`: the type of its
  interfaces, how its addresses are read, which fields a line has, and
  which of them no two ports may share.
  `ports::ax25`, `ports::netrom` and `ports::rose` implement it, each
  with the shell of its own functions.  `ports::loaded` is what those
  shells share: it reads a port file and holds the table made from it.
- `procnet` is the core of the functions that read `/proc/net`.  The
  trait `Entry` describes one kind of line: which fields it has, how many
  lines of heading come before the first, and whether the list runs from
  the first line or the last.  `procnet::ax25`, `procnet::netrom` and
  `procnet::rose` have the structures of `procutils.h`, and
  `procnet::shell` makes the linked lists a C program walks and frees.
- `serial` is the core of the lock files of `ttyutils.h`, and its shell
  also sets the modes and the speed of a line.
- `loop_port` is the core of the functions that read `ax25common.conf`.
- `daemon` has `daemon_start`, which is a few system calls in a row, so it
  has no core.  It does not use the C library's `daemon`, because that
  points the standard descriptors at `/dev/null`, and what a program that
  `ax25d` started writes to its standard error must reach `ax25d`'s.
  The calling process ends through `exit`, as with `libax25`, so its exit
  handlers run and its streams are flushed.  The new process has a copy
  of both.  Text that the program left in a buffer before the call is
  therefore written twice, unless the program flushes it first.
- `monitor` has the structure of `axmon.h` and what can be learned from
  it without a system call.  Its shell makes the packet socket through
  librax25's own `socket` and `bind`, so lsockemud serves it.
- `stream` is the core of the functions of `ax25io.h`.  It turns the
  octets that arrive into characters, taking out telnet's commands and
  recognizing the end of a line even when its octets arrive in two
  packets, and it decides how each character is written.
  `stream::telnet` has telnet's commands and the answers to them, and the
  shell has the buffers and the calls to `read` and `write`.  The
  structure that `ax25io.h` declares is the first part of a larger one,
  which also holds what the core remembers between two octets.
  `stream::compression` has the compressor, the decompressor and the
  failure that both directions share.  They are in the larger structure
  too.  `zptr` points to them while compression is on and is null
  otherwise, but librax25 never follows it.
- `mheard` has the record and the constants of `mheard.h`, which
  describe the file in which `mheardd` keeps the stations heard.  No
  function takes the record, so nothing in librax25 uses the module but
  the header generated from it.
- `field` puts text in the fixed character fields of these structures
  and takes it out again.

librax25 does not use `urf`'s types for callsigns and ROSE addresses.
[The layering](../../design/layering.md) keeps its dependencies to
`libc`, `rustix`, `flate2` and `rax25-wire`, because it runs inside other people's
programs.  The two also differ in what they accept: `libax25` reads the
empty string as the null address and a trailing `*` as a digipeater that
has repeated the frame, and `urf`'s `station::Id` refuses both.

The modules that replace functions of the C library, such as `socket`,
`receive` and `file`, are divided in the same way: the core decides which
request to make or which `errno` to return, and the shell makes the
calls.  [The design of the sockets](linux-sockets.md#testing) says what
their tests cover.  The shells, and the modules that only make system
calls, are left out when the crate is built for its unit tests, where
they would replace the test program's own `open` and `read`.  The core
modules are built.

### Headers

`librax25/include/netax25` has the headers a program includes to call
these functions: `ax25io.h`, `axcommon.h`, `axconfig.h`, `axlib.h`,
`axmon.h`, `daemon.h`, `mheard.h`, `nrconfig.h`, `procutils.h`,
`rsconfig.h` and `ttyutils.h`.  They have the names of `libax25`'s
headers, and the same functions, structures and constants, but for the
AGWPE and WAMPES interfaces that are left out.  The address structures
themselves come from `netax25/ax25.h` and `netrose/rose.h`, which are the
C library's.

Four more headers, `agwpe.h`, `agwpe_client.h`, `agwpe_config.h` and
`wampes_client.h`, declare nothing, because librax25 has no functions
for an AGWPE server or a WAMPES node.  They exist because a program may
include one and use nothing from it.  `ax25d` does this with `agwpe.h`,
and would not compile if the file were missing.  A program that does
call one of those functions fails to compile or to link.

The headers are written by cbindgen from librax25's Rust declarations
and are checked in, so compiling a program needs neither Rust nor
cbindgen.  Because the header and the library come from one declaration,
they cannot disagree about a signature or a layout.

Each header has two files in `librax25/cbindgen`.  For `axlib.h`,
`axlib.rs` names the module of librax25 that the header describes, and
`axlib.toml` is cbindgen's configuration: the note at the top of the
header, the headers it includes, and the C names of types whose Rust
names differ.  After a declaration changes, run cbindgen again in the
directory `librax25`.  This writes one header:

```sh
cbindgen --config cbindgen/axlib.toml --output include/netax25/axlib.h cbindgen/axlib.rs
```

This writes them all:

```sh
for config in cbindgen/*.toml; do
	header=$(basename "$config" .toml)
	cbindgen --config "$config" --output "include/netax25/$header.h" "cbindgen/$header.rs"
done
```

The headers were generated with cbindgen 0.29.4.  Another version may
arrange its output differently.

cbindgen puts limits on how the interface is declared in Rust.  It knows
a type by its last name alone, so the kernel's tables have `NetromNode`
and `RoseNode` where the modules could each have had a `Node`.  It turns
only public constants into macros, so the constants of the interface are
`pub` and have their C names.  It cannot write a string constant, so the
five ends of line of `ax25io.h`, such as `AX25_EOL`, are in
`ax25io.toml` and not in the Rust source.  `TRUE`, `FALSE` and the type
name `ax25io` mean nothing to librax25's own code and are declared in
the files of `librax25/cbindgen`.

### The shared library's name

The shared library carries the name `librax25.so` in its `SONAME` entry,
which `librax25/build.rs` passes to the linker.  A linker copies that
entry, and not the name of the file it opened, into the list of
libraries a program needs.  A program linked with `-lax25`, through a
symbolic link `libax25.so` that leads to librax25, therefore needs
`librax25.so` when it runs, and the link matters only while the program
is being built.  Preloading does not use the entry, and the static
archive has none.

### Storage behind returned pointers

Many of these functions return a pointer to text that the library owns.
All of that text is in memory that lives until the process ends, and
there are two kinds of it, because the manual pages make two promises.

`ax25_ntoa` and `rose_ntoa` return a static buffer that the next call
overwrites.  Each has one buffer, an array of atomic octets, written one
at a time.  Two threads that call the function at once may spoil each
other's text, as the manual page warns, but there is no data race in
librax25, and since the last octet is always zero the text always ends.
A buffer for each thread would prevent the spoiling, but would leave the
pointer dangling when its thread exits, which a static buffer does not.

The port functions return text that a program may keep for as long as it
runs.  `ax25d`, for one, may hold the callsigns of several ports at
once.  Loading a port file therefore builds a new table, publishes it
through an atomic pointer, and never frees the one it replaces.  A table
does not change once it is published, so a reader takes no lock.  Text
returned from an old table stays valid and says what it said.  When the
new table is equal to the current one it is dropped and the current one
stays, so a daemon that loads its ports again and again uses more memory
only when the file or the interfaces have changed.

The path that `ax25_config_ports_file` returns is made on first use and
never changed.

A list that a `read_proc` function returns belongs to the program until
it passes the list to the matching `free_proc` function.  `find_link`,
and `find_neigh` and `find_node` when they are given no list, return one
entry in a static structure instead, one for each function, and the next
call overwrites it.  `get_call` returns static text in the same way.
Only one thread at a time writes such a structure, but a program must not
read it while another thread calls the function.

A stream that `axio_init` returns belongs to the program until
`axio_end` or `axio_end_all` frees it.  librax25 keeps a list of the
streams that are open, through the `next` field that the header
declares, and `axio_end` does nothing with a pointer that is not in it.

### The directory of the port files

`axports`, `nrports` and `rsports` are read from `/etc/ax25`.  `libax25`
fixes the directory when it is built, and its manual pages give no way
to change it afterwards.  librax25 adds one, because tests need it and a
station may too: the environment variable `RAX25_CONFIG_DIRECTORY`
names the directory.  A program that the kernel starts setuid, setgid or
with file capabilities ignores it, as glibc's `secure_getenv` would, and
as librax25 already treats `RAX25_SOCKET`.  The variable is read once,
the first time a port file is named or loaded.

### Ports and interfaces

A port's line in `axports` has an address, and the interface with that
address is the port's device.  librax25 finds the interfaces as a
program does, from the names in `/proc/net/dev` and then
`SIOCGIFHWADDR` and `SIOCGIFFLAGS`, through its own versions of `open`
and `ioctl`.  It therefore sees lsockemud's interfaces beside the
kernel's.  Only an interface that is up counts, and only one of the
protocol's own type.

If the machine has at least one such interface, an AX.25 port whose
address matches none stays in the table without a device, and a NET/ROM
or ROSE port is left out.  If it has none at all, every port is kept and
its own name stands for its device.

A line that cannot be read is reported on standard error with its number
and left out, and the rest of the file is still loaded.

## Building a program from source

A program written for `libax25` includes headers such as
`<netax25/axlib.h>` and is linked with `-lax25`, and with `-lax25io` as
well when it uses the functions of `ax25io.h`.  Its build finds all of
these in librax25 once `librax25/install.sh` has put them in place.  The
script takes the shared library and a prefix.  From the top of the
repository:

```sh
cargo build --release -p librax25
librax25/install.sh target/release/librax25.so /usr/local
```

This installs:

```
/usr/local/lib/librax25.so
/usr/local/lib/rax25/libax25.so -> ../librax25.so
/usr/local/lib/rax25/libax25io.so -> ../librax25.so
/usr/local/include/rax25/netax25/*.h
```

The names that belong to `libax25` are in directories called `rax25`,
which no compiler or linker searches unless it is told to.  A
distribution's `libax25` package can therefore be installed on the same
machine under the same prefix, and neither replaces a file of the other.

A build is told of the directories through two flags, given here to a
`configure` script:

```sh
./configure \
	CPPFLAGS=-I/usr/local/include/rax25 \
	LDFLAGS="-L/usr/local/lib/rax25 -Wl,-rpath,/usr/local/lib"
```

The last part is for the program when it runs.  It
[needs `librax25.so`](#the-shared-librarys-name), so the dynamic linker
must find `/usr/local/lib`, and `-rpath` records that directory in the
program.  It can be left out if the system already searches the
directory, as it does once the directory is listed in `/etc/ld.so.conf`
and `ldconfig` has been run.

Three packages have been compiled from source with librax25 and its
headers, and no `libax25`:

| Package | What builds | What does not |
|---|---|---|
| ax25-apps | `call`, `listen`, `ax25mond`, `ax25rtd`, `ax25rtctl`, `ax25ipd` | `ax25netctl` |
| ax25-tools | every program, `ax25d` among them; `kissparms` from `kissparms.c` alone | |
| FPAC | every program | |

What does not build needs the functions that librax25 leaves out.
`kissparms` lists two more source files, which call the client functions
for an AGWPE server and a WAMPES node.  They do not compile with
`libax25` either, and `kissparms.c` calls nothing in them, so
`kissparms` is built without them.  `ax25netctl` is for use with
`ax25netd`, `libax25`'s AGWPE server.  `ax25netd` and `ax25tcpd`, which
come with the same collection of packages, cannot be built with librax25
either, for the same reason.

A program that builds is not always a program that is linked with the
library.  The sockets are librax25's, so a program has them only if
librax25 is in its process, and a package's build links `-lax25` only
into the programs that call one of `libax25`'s functions.  ax25-tools'
`ttylinkd`, `axgetput`, `bget` and `bput` call none: the first takes the
socket `ax25d` gives it and asks `getpeername()` who is calling, and the
other three read and write their standard input and output.  Built from
source they are linked with the C library alone.  `ttylinkd` then sees
the Unix-domain socket underneath, does not know the family of the
address `getpeername()` returns, and exits.  With the kernel's sockets
this did not matter, because the kernel had them whatever a program was
linked with.  Such a program is run with librax25 preloaded, as a
program built for `libax25` is, or its link is made to name the library
(`-Wl,--no-as-needed -lax25`).

## Differences from libax25

For well-formed input librax25 does what `libax25` does.  The table
lists the inputs for which it does not, because `libax25` misuses
memory, accepts something it cannot have understood, contradicts its own
documentation, keeps ports that are no longer in the file, or was built
without a function that its header declares.  In one case they agree
against the documentation.  A line in `rsports` has no packet length, so
there is none to look up.

| Function | Input | `libax25` | librax25 |
|---|---|---|---|
| `ax25_aton_entry` and the functions that read a path | `KZ2Y-4294967297` | reads the SSID as 1, because the number overflows an `int` | refuses it: the SSID is not between 0 and 15 |
| The same | an address that is refused, such as `KZ2Y-16` | has already written part of the address to the caller's buffer | writes nothing |
| `ax25_aton` | white space after the last word, as in `"KZ2Y VIA RELAY  "` or a line that ends in CR and LF | adds a digipeater with a blank callsign, unless the white space is one character | takes only the digipeaters that are there |
| `ax25_aton_arglist` | a list with no words | returns 72, with an address it has not written and a count of -1 digipeaters | returns -1 with a message |
| All but `strupr` and `strlwr` | a null pointer | crashes | returns -1 with a message where the function reads text; `ax25_ntoa` and `rose_ntoa` return the empty string, `ax25_cmp` and `rose_cmp` return 1, and `ax25_validate` returns 0 |
| The functions that load a port file | a callsign with a leading zero in its SSID, `KZ2X-07` | gives the port's address as `KZ2X` | gives it as `KZ2X-7` |
| The same | a word that is no callsign, such as `KZ_X`, `KZ2X-16`, `KZ2XABC` or `*` | loads the port with that word as its address, and `nr_config_get_port` then writes a message each time its search passes that port | reports the line and leaves it out |
| `rs_config_load_ports` | an address that is not ten digits, such as `310012345` or `31001234AB` | loads the port with that word as its address, and `rs_config_get_port` then writes a message each time its search passes that port | reports the line and leaves it out |
| `nr_config_load_ports` | an alias longer than six characters, `KZNODE7` | loads the port with it | reports the line and leaves it out |
| The same | a callsign with a digipeater's mark, `KZ2X-1*` | gives the port's address as `KZ2X-1*` | gives it as `KZ2X-1` |
| The same | a number too large for an `int`, such as a packet length of 4294967297 | loads the port with a different number, here 1 | reports the line and leaves it out |
| The same | a line longer than about 250 characters | reads it as two lines, so the description is cut and the rest is reported as a bad line | reads the whole line |
| `nr_config_load_ports`, `rs_config_load_ports` | a second load in one process | adds to the ports of the first: a line whose name, address or alias is already loaded is refused as a repeat, a port that has left the file stays, and the result counts only the lines this call accepted | replaces the ports, as `ax25_config_load_ports` does in both libraries |
| `ax25_config_get_port` | an address of seven zero octets | finds no port, although the manual page says that a zeroed address gives `*` | returns `*`, as for a blank callsign |
| `nr_config_get_port` | an address of seven zero octets, or a blank callsign | finds no port, although the manual page says the same of all three protocols | returns `*`, as `ax25_config_get_port` does |
| `rs_config_get_paclen` | a name that is no port's | returns 128, as for every port, although the header says 0 | the same |
| The functions that find a port by its device or its address | a null pointer | crashes | finds no port |
| `axio_compr` | any call | returns -1, and the stream stays uncompressed: the build looks for zlib but never defines the macro that the stream code tests, so compression is compiled out | returns 0, and compresses both directions once the flag is 1 |

## Answers the documentation leaves open

The headers and manual pages do not say what some calls do, and no
recorded answer of `libax25`'s settles them.  librax25 does what the
table says, and the tests ask only librax25 about these calls.

| Function | Question | librax25 |
|---|---|---|
| The functions that read `/proc/net` | what happens when the file is absent | they return null with the `errno` of the failed `open`, and write no message |
| The same | what a line that cannot be read does | it is left out, without a message |
| The same | what a number gives that its field has no room for | the nearest number the field can hold |
| `read_proc_ax25` | what a source address with a trailing `*` gives | the address without it; a digipeater keeps its `*` |
| `read_proc_nr`, `read_proc_nr_nodes` and those for ROSE | the order of the list | the order of the file; `read_proc_ax25` and `read_proc_nr_neigh` are recorded, and run from the last line to the first |
| `read_proc_nr_nodes` | how the station's own ports, which come first in the list, are written | the callsign always with its SSID, as in `KZ2X-0`, which is how the kernel writes a node |
| `find_link`, `find_node` | whether small letters match capitals | they do in a callsign and in an alias, and not in the name of a device |
| `find_link`, `find_neigh`, `find_node` | how long an entry lasts when the function was given no list | until the next call of the same function |
| `daemon_start` | what else the new process gets, and what 0 and 1 mean when `libax25_util(3)` contradicts `daemon.h` | its own session, the root directory, a file mode creation mask of 0, and `SIGTTOU`, `SIGTTIN` and `SIGTSTP` ignored; the standard descriptors stay as they were; it returns 1 in that process, as recorded, and 0 if it cannot start it |
| The same | what it does in a process whose parent is init | it makes no new process and no new session, and leaves those three signals alone; the rest is the same |
| `tty_raw` | the modes of a raw line beyond the handshake | those of `cfmakeraw`, with the receiver on and the modem's lines ignored |
| `tty_speed` | which speeds are accepted | any above zero that the line's driver takes, for input and output alike |
| `tty_is_locked`, `tty_lock`, `tty_unlock` | where the lock file is and what is in it | `/var/lock/LCK..` and the last part of the line's name, with the process ID in ten characters and a newline, as the Filesystem Hierarchy Standard says |
| `tty_is_locked`, `tty_lock` | whose lock counts | that of another process that still runs; a lock whose process has ended, or that is the caller's own, is replaced, and one that names no process counts as held |
| `tty_unlock` | whether it removes the lock of another process | it does, since the program may have forked after it made the lock |
| `ax25common_config_load` | what a bad line does | the call returns -1 with a message that has the line's number, and writes nothing to the structure |
| The same | which lines are bad | any but a comment that starts with `#`, a blank line and the four that `axcommon.h` lists with one value each; of two lines about one thing the last counts |
| `axmon_open` | which error a port gives that is in `axports` and has no interface that is up | `ENXIO`; `EINVAL` is for a name that is not in `axports` |
| The same | whether the program must have loaded `axports` first | no; librax25 loads it if nothing has |
| The same | what the structure holds after a failure | no sources, so that the program may still pass it to `axmon_close` |
| The same | which `errno` a failed `socket` gives | the call's own, except that `EAFNOSUPPORT` becomes `ENXIO`, since there is then no source of frames |
| `axmon_poll` | what `ready` holds when no source is ready, and after an error | 0 when the time ran out; after an error it is not written |
| `axmon_read` | what a `framed` other than 0 gives | `EINVAL`, since librax25 opens no such source |
| `axmon_retire` | what an index gives that is no source's | the number of sources left, with nothing closed |
| `axmon_source_name` | the same | the text `no source` |
| `axmon_close` | whether it returns a value, since `libax25_monitor(3)` says it does | none, as in the header |
| `axio_init` | which arguments it refuses | with `EINVAL`, an end of line that is null, empty or longer than three octets, and a packet length outside 1 to 4096 |
| `axio_paclen`, `axio_eolmode`, `axio_tnmode` | what they return | the value there was before; `axio_paclen` and `axio_eolmode` return -1 with `EINVAL` for one they do not accept, and change nothing |
| `axio_eolmode` | what the modes do | `EOLMODE_TEXT` gives a newline for the end of a line and writes the end of a line for a newline; `EOLMODE_BINARY` changes nothing; `EOLMODE_GW` gives and takes `INTERNAL_EOL`, so that a newline is an octet like any other |
| `axio_putc` | what it returns for an octet, and what `INTERNAL_EOL` does outside `EOLMODE_GW` | the octet as an unsigned number; it writes the end of a line in every mode |
| `axio_puts`, `axio_printf` | what they return, and whether `axio_puts` adds a newline | the number of characters given, before translation, or -1; it adds none |
| `axio_flush`, and the functions that write | what happens to output that cannot be written | it stays in the buffer, and the call returns -1 with the `errno` of `write` |
| The functions that write | when a packet is sent | when the program flushes, or when it writes one more octet than the packet length |
| `axio_getc`, `axio_getline` | what the end of the input gives | -1 and null, with `ENOTCONN`, which is what `axio_gets` is recorded to leave; a last line that has no end is returned first |
| `axio_getline` | what happens to part of a line when a non-blocking read finds no more | it is kept, and the next call goes on from there |
| `axio_gets`, `axio_getline` | what a line longer than the buffer gives | as much as fits, and the rest at the next call |
| `axio_gets` | how an error is told from an empty line, since both return 0 | by `errno`, which is unchanged after a line |
| `axio_tnmode` | which telnet options are accepted | echo, after `axio_tn_will_echo`, and line mode, after `axio_tn_do_linemode`; every other is refused at once |
| The same | what a carriage return and a null octet mean | the end of a line, as a telnet client may send for the return key |
| `axio_tn_will_echo`, `axio_tn_wont_echo`, `axio_tn_do_linemode` | what they do before `axio_tnmode`, and when the command is sent | they write nothing and return 0; the command waits in the buffer with the rest of the output |
| `axio_compr` | what happens to output that was written before the call and not yet sent, and to input that was received and not yet read | the output is sent as it is, ahead of the compressed octets; the input is taken to be compressed |
| `axio_flush` | what it returns when compression is on | the number of compressed octets it sent; 0, with nothing sent, when nothing was written since the last flush, even if that is the first |
| The functions that write | whether they fail too, once compression or decompression has failed | they do, with the same `errno` |
| The functions that read | what happens to text that comes before the corrupt octets or the end of the zlib stream | it is returned first |
| The same | what a zlib stream with a preset dictionary gives | `ZERR_DATA_ERROR` |
| The same, and those that write | when `ZERR_MEM_ERROR` is given | never; Rust ends the program when there is no memory |
| `axio_cmpeol` | what it returns | 0 when the two ends of line are the same, and otherwise -1 or 1 |
| `axio_end`, `axio_end_all` | what happens to waiting output and to the descriptors | the output is written if it can be, and the descriptors stay open |
| `get_call` | whether the callsign has an SSID of zero | it is as the kernel's file writes it |

## Testing

The method is to ask both libraries the same questions.  For each group
a C program under `interop/src/librax25/c` calls the functions over a
table of inputs and prints a line for each call.  The answers are in a
file beside it, taken from `libax25` and checked against the manual
pages, never from librax25.  A test in
`interop/tests/ours/librax25/programs` links the program with librax25
and compares its output with that file.  A live test in
`interop/tests/libax25/lsockemud/libax25.rs` links the same program with
`libax25` and compares its output with the same file.  The two libraries
agree when both tests pass.

A second program of the address functions, and one of each protocol's
port functions, makes the calls in the table of differences.  It has two
files of answers, one for each library.  The programs of the kernel's
tables, the daemon, the serial lines, `ax25common.conf`, the monitor and
the streams ask about calls whose answer from `libax25` is not recorded,
and only librax25 is asked.  In a live test, though, one program for
each of the readers of `/proc/net`, `daemon_start` and the streams runs
once with `libax25`'s functions and once with librax25's, and must print
the same.  In two others, one program that turns on compression and
writes three lines is linked with `libax25io`, whose lines arrive as
plain text, and with librax25, whose lines a second stream of librax25's
must decompress.

The programs under `interop/src/librax25/c` include librax25's headers
when they are linked with librax25 alone, and `libax25`'s when a live
test links them with `libax25`.  The tests in
`interop/tests/ours/librax25/programs/headers.rs` are about the headers
themselves.  The directory must have the headers listed above and no
others.  Each header must compile when it is the only one included.  A
program that takes the address of every function through the headers
must link with librax25.  And each file must be exactly what cbindgen
writes from the source, so a declaration cannot change and leave an old
header behind.  That last test runs `cbindgen`, which must be installed.

The tests in `interop/tests/ours/librax25/programs/install.rs` run
`install.sh` into an empty directory and compare everything it leaves
there.  They also build a program from what it installed, with the flags
given above, and run it.

The lock files of serial lines are tested in a directory of the test's
own, not in `/var/lock`.

The port programs run twice.  In one run there are no interfaces.  In
the other lsockemud serves some, and in the live test the program is
linked with `libax25` first and librax25 after it, so that `libax25`'s
functions are called and reach lsockemud's interfaces through librax25's
`open` and `ioctl`.  The programs of `nrports` and `rsports` load each
file in a process of its own, since `libax25` would add its ports to
those of the file before.

A program built against `libax25` is also run with librax25 preloaded by
every other live test of lsockemud: `call`, `listen`, `ax25d`, the
ax25-tools and FPAC's node all take their addresses and ports from
librax25 there.
