# lsockemud

Linux's AX.25, NET/ROM and ROSE sockets without the kernel.  Linux
removed its implementation of the three protocols in 2026, and the
programs written for its sockets, `call` and `listen`, `ax25d` and the
services it starts, nodes, BBSs and APRS programs, now fail at
`socket()`.  lsockemud gives them their sockets back with
[packetd](../packetd) underneath.  It is a client of packetd's session
interface, beside kissemud and ipgated, and it answers for every
`AF_AX25`, `AF_NETROM` and `AF_ROSE` socket that a program opens
through [librax25](../librax25), and for the `AF_PACKET` sockets that
watch AX.25 traffic.

A program needs no change to its source.  librax25 defines the C
library's `socket`, `bind`, `connect` and the other functions a
program calls on such a socket, asks lsockemud about each call on one
of its sockets over a Unix-domain socket, and makes every other call
as the C library would.  The socket a program holds is one end of a
socket pair whose other end lsockemud holds, so once a call is
connected the program reads and writes it directly, and a service that
`ax25d` starts on an accepted socket works without the library at all.
lsockemud also answers for the network interfaces the kernel had for
each port, such as `ax0`, `nr0` and `rose0`, and serves the files
under `/proc/net` that programs read, so that `libax25` finds its
ports as it always did.

[The design](../docs/lsockemud/design/linux-sockets.md) says what each
call does, which of packetd's facilities answers it, and where
lsockemud departs from the kernel.

## Running

```sh
lsockemud lsockemud.kdl
```

`lsockemud --check lsockemud.kdl` reads the configuration, prints
packetd's address, the service socket, the interfaces and the
associations it would serve, and exits.

```kdl
daemon {
    address unix "/run/packetd/sessions.sock"
}
socket "/run/lsockemud/lsockemud.sock"
interface "ax0" {
    ax25 {
        port "vhf"
        id "KZ2X-1"
    }
}
interface "nr0" {
    netrom {
        id "KZ2X-2"
        alias "KZNODE"
    }
}
interface "rose0" {
    rose {
        address "3100123456"
    }
}
user 1000 "KZ2X"
```

`daemon.address` is packetd's `sessions.address`, as it is for
kissemud.  `socket` is the path of the service socket librax25
connects to, `/run/lsockemud/lsockemud.sock` when the configuration
does not name one.  Its owner, group and mode decide who may use
lsockemud: a process that can connect to it can bind any address the
configuration allows, as any process could with the kernel's
implementation.

lsockemud sets no mode on the socket.  It is created with the mode the
umask lsockemud runs with leaves, in a directory the operator provides,
so whoever starts lsockemud decides who may connect: by the umask, and
by the owner, group and mode of the directory.  Under systemd, a unit
can make the directory, give it to a group of users allowed to use
lsockemud, and set the umask:

```ini
[Service]
User=lsockemud
Group=ax25
RuntimeDirectory=lsockemud
RuntimeDirectoryMode=0750
UMask=0007
ExecStart=/usr/bin/lsockemud /etc/lsockemud.kdl
```

Here the socket is `/run/lsockemud/lsockemud.sock` with mode 0770, and
only members of the group `ax25` can reach it.  Started another way,
lsockemud gets the umask of whatever starts it.

Each `interface` is one the kernel would have had, under the name that
programs and the operator's `axports`, `nrports` and `rsports` know it
by, with the address that was its hardware address.  An `ax25`
interface is one of packetd's ports and the station's address on it.
A `netrom` interface is an address that NET/ROM sockets may bind, with
the alias advertised for it while a program listens there.  A `rose`
interface is one of the X.121 addresses the station's identity gives
it.  lsockemud refuses to start when the kernel has an interface of a
name the configuration gives, since programs would reach the kernel's.
`user` associates a user id with an address, as `axparms --assoc`
did, and lsockemud applies the association when that user binds, as
the kernel did.

## Programs

A program uses librax25 in one of three ways.  It may be linked with
the library ahead of the C library, started with the library
preloaded, or linked statically with the archive:

```sh
cc -o program program.c -L/path/to/lib -lrax25
LD_PRELOAD=/path/to/lib/librax25.so program
cc -static -o program program.c /path/to/lib/librax25.a
```

librax25 finds lsockemud at `/run/lsockemud/lsockemud.sock`, or at the
path in the environment variable `RAX25_SOCKET`, which a setuid,
setgid or file-capable program ignores.  When lsockemud is
not running, `socket()` fails with `EAFNOSUPPORT`, as it did on a
kernel without the family.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
cargo build --release -p lsockemud -p librax25
tools/test.sh -p lsockemud -p librax25 -p rax25-wire
tools/lint.sh -p lsockemud -p librax25 -p rax25-wire
```

The build leaves `lsockemud`, `librax25.so` and `librax25.a` in
`target/release`.

## License

ISC.  See `LICENSE`.
