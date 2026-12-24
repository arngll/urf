# lsockemud

lsockemud is a daemon that provides Linux's AX.25, NET/ROM and ROSE
sockets on a system whose kernel does not have them.  Linux removed its
implementation of the three protocols in 2026, so programs written for
those sockets now fail at `socket()`.  These include `call`, `listen`,
`ax25d` and the services it starts, and node, BBS and APRS programs.
lsockemud lets them run again, with no change to their source.

The protocols themselves run in [packetd](../packetd), a daemon that
speaks AX.25, NET/ROM and ROSE on the station's radio ports and serves
client programs through a gRPC interface, called its session interface.
lsockemud is one of those clients, as are kissemud, which emulates a
TNC, and ipgated, which carries IP over packet radio.

Programs reach lsockemud through [librax25](../librax25), a C library
that is linked with a program or preloaded when it starts.  librax25
defines its own versions of `socket`, `bind`, `connect` and the other C
library functions that a program calls on an AX.25, NET/ROM or ROSE
socket.  When a call is on one of lsockemud's sockets, the library asks
lsockemud about it over a Unix-domain socket; it makes every other call
as the C library would.  lsockemud implements every `AF_AX25`,
`AF_NETROM` and `AF_ROSE` socket that a program opens this way, and the
`AF_PACKET` sockets that watch AX.25 traffic.

The socket that a program holds is one end of a socket pair, and
lsockemud holds the other end.  Once a call is connected, the program
therefore reads and writes the socket directly.  A service that `ax25d`
starts on an accepted socket, and that only reads and writes it, works
without the library.

The kernel also had a network interface for each port, such as `ax0`,
`nr0` and `rose0`.  lsockemud answers for these interfaces in the
kernel's place, and serves the files under `/proc/net` and
`/proc/sys/net` that programs read, so `libax25` finds its ports as it
always did.

[The design](../docs/lsockemud/design/linux-sockets.md) describes what
each call does, which of packetd's facilities it uses, and where
lsockemud departs from the kernel's behavior.

## Running

```sh
lsockemud lsockemud.kdl
```

`lsockemud --check lsockemud.kdl` reads the configuration, prints
packetd's address, the service socket, the interfaces, the user
associations and the neighbors it would serve, and exits.

The configuration is a KDL document:

```kdl
daemon {
    address unix "/run/packetd/sessions.sock"
    control unix "/run/packetd-control/control.sock"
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

`daemon.address` is the address of packetd's session interface, which
packetd's own configuration calls `sessions.address`.  kissemud's
configuration has the same setting.

`daemon.control` is packetd's control socket, which packetd's own
configuration calls `control.address`.  lsockemud uses it only to change
the station's routes and neighbors when a program asks for that through
a socket, as `axparms`, `nrparms`, `rsparms` and FPAC's `fpad` do.  It
may be left out, and those requests then fail with `EPERM`.  The account
that runs lsockemud needs permission to connect to it.

`socket` is the path of the service socket, the Unix-domain socket that
librax25 connects to.  The default is `/run/lsockemud/lsockemud.sock`.
The owner, group and mode of the socket determine who may use lsockemud.
A process that can connect to it can bind any address the configuration
allows, just as any process could with the kernel's implementation.
The kernel required the capability `CAP_NET_RAW` to make a raw AX.25
socket or a packet socket, which `listen` and `mheardd` use to see the
traffic on a port.  lsockemud makes one only for the superuser and for
the user it runs as.

lsockemud does not set the socket's mode.  The mode comes from the umask
that lsockemud runs with, and the operator provides the directory, so
whoever starts lsockemud decides who may connect: through the umask, and
through the owner, group and mode of the directory.  Under systemd, a
unit can create the directory, give it to a group of users allowed to
use lsockemud, and set the umask:

```ini
[Service]
User=lsockemud
Group=ax25
RuntimeDirectory=lsockemud
RuntimeDirectoryMode=0750
UMask=0007
ExecStart=/usr/bin/lsockemud /etc/lsockemud.kdl
```

With this unit the socket is `/run/lsockemud/lsockemud.sock` with mode
0770, and only members of the group `ax25` can reach it.  If lsockemud
is started some other way, it inherits the umask of whatever starts it.

Each `interface` block describes an interface that the kernel would have
created.  It has the name that programs and the operator's `axports`,
`nrports` and `rsports` files use for it, and the address that the
kernel reported as its hardware address.  An `ax25` interface is one of
packetd's ports, with the station's address on that port.  A `netrom`
interface is an address that NET/ROM sockets may bind, with the alias
that is advertised for it while a program listens there.  The address
must be the station's NET/ROM node address or one of the `own_address`
entries in the `netrom` block of the configuration that gives packetd
the station's addresses.  A `rose` interface is one of the station's
X.121 addresses, which are the `address` entries in the `rose` block of
the same configuration.  lsockemud asks packetd for the station's
addresses when it starts and refuses to run if an interface's address is
not among them, so packetd has to be configured first.  If the kernel
already has an interface with one of the configured names, lsockemud
refuses to start, because programs would reach the kernel's interface
instead.

`user` associates a user id with an address, as `axparms --assoc` did.
lsockemud applies the association when that user binds a socket, as the
kernel did.

A `neighbor` block, which the example leaves out, names a far station
and sets options for it.  The one option so far,
`drop-first-datagram-octet`, reproduces a defect of the kernel's
datagram sockets for a program that depends on it.  [The errata
document](../docs/design/linux-ax25-errata.md) describes the defect
under A1 and shows the block.

## Running alongside a ROSE node program

FPAC's `fpad`, and any program like it, gives users access to a ROSE
node and maintains the node's routes.  packetd can do both of these
itself, so an operator who runs such a program through lsockemud has to
decide which of the two does each.

While `fpad` is listening as a digipeater at its callsigns, it receives
the connection requests sent through them.  While it is stopped or
restarting, packetd handles those requests as it does when there is no
such program.  If a request goes through one of the station's own
callsigns followed by a ROSE address, packetd answers it and places the
ROSE call for the user itself.  If a ROSE call is made to the station's
address and no program is listening for it, packetd puts it through to a
user on the port named by `user-port` in the `rose` block of its
configuration, if that is set.  Users are therefore still served while
`fpad` is down, but by packetd and in a different way.

To leave calls from the network to FPAC alone, leave `user-port` out of
packetd's configuration.  packetd has no setting that stops it from
answering a user's request through one of its own callsigns.  If a
callsign is used only by FPAC, and packetd does not hold it on the port,
nothing answers requests through it while `fpad` is down.

`fpad` sets the station's ROSE routes, so `daemon.control` has to name
packetd's control socket on a station that runs FPAC.

When `fpad` starts, it clears the ROSE routing table and then adds the
routes listed in its own configuration.  lsockemud does what it asks, so
every ROSE route that packetd holds is removed, whoever added it,
including routes added with packetd's control program, `packetctl`.
When running FPAC, keep the station's ROSE routes in FPAC's
configuration and nowhere else.

Options that work around the ROSE implementation at the far end of a
call, such as `message-per-packet` for a Linux node, are not routes.
They stay in packetd's identity file, in a `prefix` block, and apply to
calls whose far end has an address beginning with that block's digits.
`fpad` cannot change them by clearing and adding routes.

## Programs

There are three ways for a program to use librax25.  It can be linked
with the library ahead of the C library, started with the library
preloaded, or linked statically with the archive:

```sh
cc -o program program.c -L/path/to/lib -lrax25
LD_PRELOAD=/path/to/lib/librax25.so program
cc -static -o program program.c /path/to/lib/librax25.a
```

librax25 looks for lsockemud at `/run/lsockemud/lsockemud.sock`, or at
the path in the environment variable `RAX25_SOCKET` if that is set.  A
program that is setuid, setgid or has file capabilities ignores the
variable, and also `RAX25_CONFIG_DIRECTORY`, which names the directory
of the port files if it is not `/etc/ax25`.  When lsockemud is not
running, `socket()` fails with `EAFNOSUPPORT`, as it did on a kernel
without the family.

## Building and testing

The tools print JSON.  They exit with 0 when the check is clean and 2
when it is blocked.

```sh
cargo build --release -p lsockemud -p librax25
tools/test.sh -p lsockemud -p librax25 -p rax25-wire
tools/lint.sh -p lsockemud -p librax25 -p rax25-wire
```

The build leaves `lsockemud`, `librax25.so` and `librax25.a` in
`target/release`.

## License

ISC.  See `LICENSE`.
