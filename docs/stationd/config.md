# Configuration reference

`stationd` and `ubbnode` read the same station configuration.  stationd
reads station.kdl by default or else the path given on the command line,
and it gives the path to each ubbnode that it starts.  `stationd
--check` reads a file and reports every error in it, or prints what
would run if there are none.  `packetd`, `aprsd`, `kissemud` and
`timberwolf` take `--check` too, each for its own file and its own
schema.  They list every key that the schema refuses.  If the keys are
all good, they report the first value that the parser refuses, and if
there is none, they print what would run.  With `--check`, none of these
programs binds, dials or opens a device.

What `stationd --check` prints begins with the station's callsign and
the nodes that it runs.  For NET/ROM that is the node's address and
alias, and then each static route with its neighbor, port and quality,
and `inp3` if INP3 measures it.  For ROSE it is the node's AX.25
address, its X.121 address and the other addresses it covers, which are
the rest of the `rose` block's, those that `reserve` holds and those of
lsockemud's interfaces.  Each static ROSE route follows, with its
neighbor, its port and the digits that an address must begin with to
take it, then each ROSE node that a `node` line names, with its address,
and then each `prefix` block with its options, in the order of the
prefixes' digits.  The station's ARNGLL address and the reserved
addresses have a line each.  Then come the `port` blocks.  A port that
has an address of its own, or addresses that it digipeats for, has a
line that gives them.  After it comes each neighbor that the block
names, with its port and whichever of its digipeaters, mode, `max_calls`
and options the block gives.  The options of a prefix or a neighbor are
always in the same order, the one in which `packetctl` prints them,
whatever their order in the file.  The rest says where packetd is, which
programs stationd starts and with what arguments, what lsockemud serves,
where each listener and service answers, how the program of each `spawn`
block is attached, what call each gateway places, where each beacon is
sent and how often, and how each forwarding partner is reached.  The mail
beacons of the BBS have a line each, to `FBB` and to `MAIL`, and one that
is turned off has none.  An AX.25 address that `ports=` limits has those
ports after it, as in `N7LEM-1 (on port vhf0)`, and a TCP address with a
`tls` block is marked `(tls)`.

An idle limit other than five minutes has a line, `idle limit: 30m` or
`idle limit: never`.

The last lines give the path of every program that the station would
start, each as `program NAME: PATH`: the daemons in the order stationd
starts them, then the helpers, which are the programs started for a
connection, a session or a call, and then the program of each `spawn`
block.  A program that nothing in the configuration would start is not
listed.  If one of those listed is missing or cannot be executed,
`stationd --check` names it with its path and the reason, and fails.  It
asks as the user who runs it, so a check by the station's own user is
the one that says what the station can do.

The command of a `spawn` block may be only a name, which is looked for in
`PATH`.  The check searches the `PATH` it was itself run with, and that
may differ from the one systemd gives the station.  If any program is
only a name, a line `PATH searched: ` after the programs gives the `PATH`
that was searched, and so does the reason if a name is not found in it.

`stationd --port-file PATH` and `aprsd --port-file PATH` write the
addresses they bound to `PATH` once everything is listening, as a JSON
list of `service` and `address`.  This is how to find the port that was
chosen when the configuration says port 0.  `PATH` must not exist
beforehand.  stationd's services are `telnet`, `ssh`, `http`, `smtp`,
`pop3`, `imap`, `nntp`, `ftp`, `finger`, `relay`, `ttylink` and
`ttylink.operator`.  The `tcp` addresses of the node, the BBS, chat and
the CONVERS conference are listed as `node`, `bbs`, `chat` and `convers`,
and those of a `spawn` or `gateway` block as `spawn.` or `gateway.`
followed by the block's name, such as `spawn.WX`.  A service with several
addresses is listed once for each.  A listener that failed to start is
logged and left out.  aprsd's one service is `aprs`.  A Unix socket is
not in the list, because its path is the one that the configuration
gives.

**Presence means enabled.**  A service runs if its section is present in
the file, and leaving the section out turns it off.

## A station's config

```kdl station
station {
    id "N7LEM"
    storage "/var/lib/urf"
    sockets "/run/urf"
    position 47.6 -122.3
}
tls {
    auto_cert #true
}
netrom {
    id "N7LEM-3"
}
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
telemetry {
    log_filter "info"
}
services {
    node { address netrom "LEM" }
    aprs {
        address unix "/run/aprsd/aprs.sock"
    }
    telnet { address tcp "127.0.0.1" 8010 }
    ssh { address tcp "*" 8022 }
    http {
        address tcp "*" 8080
        address tcp "*" 8443 { tls {} }
    }
    finger { address tcp "127.0.0.1" 79 }
    bbs {
        address ax25 "N7LEM-1"
        address netrom "LEMBBS" quality=200
        smtp { address tcp "127.0.0.1" 2525 }
        pop3 { address tcp "127.0.0.1" 1110 }
        ftp { address tcp "127.0.0.1" 2121; passive_ports 50000 50100 }
        abtp { address ax25 "N7LEM-3" }
        forward_remote {
            id "VK2DOT"
            fwd_interval 600
            ax25 port="vhf0"
            abtp password="s3cret" id="VK2DOT-3"
        }
        forward_remote {
            id "W1AW"
            to_calls { - "W1AW" }
        }
    }
    chat {
        address ax25 "N7LEM-2"
        address netrom "LEMCHT" quality=255
        welcome "Welcome to LEM chat"
    }
    relay { address tcp "127.0.0.1" 8772 }
    spawn "WX" {
        command "/usr/local/bin/wx" "--raw"
        address ax25 "N7LEM-4"
        attach "pty"
    }
}
```

## A ttylink operator port

```kdl ttylink
station {
    id "KZ2X"
    storage "/var/lib/urf"
    sockets "/run/urf"
}
ttylink {
    address ax25 "KZ2X-4"
    address netrom "KZTALK" quality=200
    address tcp "*" 87
    operator {
        address tcp "*" 9030
        callsign "KZ2X"
        slots 2
        busy "The operator is busy.  Leave mail for KZ2X at KZ2X."
        away "The operator is away.  Leave mail for KZ2X at KZ2X."
    }
}
```

## How to read the tables

Every key is listed under the section it belongs to, as `section.key`.
Some groups of keys are used in several places (the listener keys, the
address kinds, a `duration`).  Each of these is described once, where it
first appears, and the other places refer to it.

An `address` names its kind first: `address tcp "127.0.0.1" 8010`,
`address ax25 "N7LEM-1"`, `address netrom "LEMBBS" quality=200`,
`address unix "/run/packetd/client.sock"`,
`address url "http://host:port"`.  The kinds a section takes are listed
with it.

A *string* is quoted, and a *station ID* is a string such as
`"N7LEM-1"`.  A *bool* is `#true` or `#false`.  An *integer* has the
range shown.  A *path* is a string naming a file or directory.  A *list*
is dash items, `bad_words { - "drat" }`.  A *block* has children in
braces, and *blocks* may repeat.  A *duration* is a string such as
`"24h"`, `"2h30m"` or `"PT90S"`, or an integer number of seconds.  The
intervals of the BBS's `maint` and `beacon` blocks may also be written
as a block of `secs` and `nanos`.  The two intervals here are an hour
and half an hour:

```kdl

services {
    bbs {
        maint { interval { secs 3600; nanos 0 } }
        beacon { every "30m" }
    }
}
```

A section's heading says which binary uses it: stationd, ubbnode, or
both.  In a section that both use, a key that only one of them uses says
so.

## `station` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `station.id` | station ID | required | The station ID, at which the node answers and from which it calls. |
| `station.storage` | path | required | The directory of the SQLite databases, the SSH host key and `ubbnode.log`, the log of every session's ubbnode, which the web interface's log viewer shows; `":memory:"` keeps nothing, and the station then has a new host key each time it starts and no log of its sessions.  `messagesd.storage` can put the messages somewhere else. |
| `station.sockets` | path | required | The directory of the Unix-domain sockets on which the station's services answer.  stationd makes it, open to its own user alone, and makes each service's socket in it when it starts.  Two stationds cannot share one: the second does not start (stationd). |
| `station.libexec` | absolute path | the directory of the program that asks | The directory of the helpers, the programs started for a connection, a session or a call: `telnet`, `ssh`, `sftp`, `finger`, `smtp`, `pop3`, `imap`, `nntp`, `ftp`, `relay`, `term`, `ubbnode` and `rfmsgsfwd`.  A station whose programs are all in one directory needs no such line ([install-layout](design/install-layout.md)). |
| `station.ctext` | string | `""` | The connect text sent to a caller (ubbnode). |
| `station.info` | string | `""` | What the `INFO` command shows (ubbnode). |
| `station.locator` | string | `""` | The Maidenhead locator, which the web interface reports (webd). |
| `station.position` | latitude and longitude | none | Where the station is, in decimal degrees.  The `APRS` command and the APRS web pages measure distances from it.  The position that aprsd beacons is `aprs.position` in its own file. |
| `station.password_hash` | block | the three below | How hard a new password is to hash: the Argon2id work factor used when a password is set at the BBS, by `userd add-sysop` or in the web interface's user form (userd).  An existing hash keeps the factor it was made with. |
| `station.password_hash.memory_kib` | integer, 8 × `lanes` or more | `19456` | The memory each hash takes, in KiB. |
| `station.password_hash.passes` | integer, 1 or more | `2` | The passes over that memory. |
| `station.password_hash.lanes` | integer, 1 or more | `1` | The lanes the memory is split into. |
| `station.shutdown_grace` | duration | `"1m"` | How long a station that is shutting down waits for its sessions and TTY-Link conversations to end, counted from when they are told.  The wait is over sooner if the last of them ends, and `0` waits for none (stationd). |
| `station.idle_limit` | duration, or `#null` | `"5m"` | How long a session may be idle, with nothing passing in either direction, before it is ended.  `#null` is no limit, and zero is refused.  The node's `IDLETIME` command sets another limit for one session, or no limit if the sysop gives `IDLETIME NONE`, and `IDLETIME 0` goes back to this one (ubbnode).  In a call over the air to a `spawn` program attached as `pty` or `socket` the limit is not applied while the program runs, only to the caller's taking the last of its output (`term`). |

## `tnc` (stationd)

Where to reach packetd, which does for the station what a TNC used to
do.  stationd starts packetd itself only if [`programs`](#programs-stationd)
names it.  If the `tnc` section is absent, the station runs without packetd.  A
session's ubbnode asks stationd for packetd's address, so it uses the one
that stationd was started with.

stationd gives packetd its identity on the control socket and tells it to
serve its clients.  It then connects at `tnc.address`, opens its
listeners, and tells packetd to start its ports, so no call arrives
before the station can answer it.  It does the same again after packetd
restarts.  Until it can reach the control socket, the station has no
packet radio, and stationd logs a warning each time it fails.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tnc.control` | `unix "/path"` | required by stationd | packetd's control socket, the one that `control` names in packetd's own configuration. |
| `tnc.address` | `unix "/path"` or `url "http://host:port"` | required | packetd's session interface: a socket on this host, or an endpoint elsewhere. |
| `tnc.descriptors` | `unix "/path"` | required by stationd if a call over the air can reach a program | The socket on which packetd passes file descriptors, the one that `clients` names as `descriptors` in packetd's own configuration.  stationd takes each call that a program will answer from this socket, for `ubbnode` and for a `spawn` service alike, and gives a call to `chatd` when another node calls a conference to link to it.  A station needs none if every callsign it answers at belongs to `ttylink`, and it has no `rose` section, because the node answers at every address no service claims. |

## `netrom` (both)

How this station is reached over NET/ROM.  The block gives the address
of the NET/ROM node and its static routes, written as they are in
`packetctl.kdl` (`urf::packet::identity::parse`).  The node's alias is
the `address netrom` line of [`services.node`](#servicesnode), and other
nodes list it with `netrom.id`.  Each service is advertised under its
own `address netrom`, so a caller asking for `KZPAD` gets whichever
service claimed that alias.  An alias may be claimed only once among the
node, the services, `ttylink` and the interfaces of
[`lsockemud`](#lsockemud-stationd).

The node answers NET/ROM circuits at `netrom.id`.  If there is no
`netrom` block, it answers at `station.id`, and its alias is whatever
`packetctl` gave packetd.  packetd names the node in NODES by packetd's
own NET/ROM callsign, and announces it only while something answers
there, so the two callsigns must agree.  A node at the station callsign
needs nothing more in packetd.  A node at another ID, say `AB8PA-3`,
needs the `netrom` block `id "AB8PA-3"` and its NET/ROM ports named
`AB8PA-3`.  The station callsign is then never advertised, because
nothing answers it over NET/ROM.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `netrom.id` | station ID | required in the block | The station ID NET/ROM circuits are addressed to, when it is not `station.id`. |
| `netrom.route` | neighbor, `port=`, `quality=`, `inp3=`, `negative_limit=`, repeats | none | A static NET/ROM route: `route "VK2DOT" port="vhf" quality=200 inp3=#true`, the neighbor locked at that quality (1 to 255), measured by INP3 when `inp3` is `#true`.  `negative_limit="30s"`, only with `inp3=#true`, is how long the link may take to accept word that a node is lost or further away before packetd makes the link again: a time more than zero, 10 s if not given, or `"none"` for no limit. |

If the configuration names any of `netrom`, `rose`, `flexnet`, `arngll`
or `port`, stationd gives packetd the station's identity and static
routes, at boot and again after packetd restarts.  It uses `Configure`
and the `Neighbor*` and `Route*` operations of `Control` (packet-api.md,
"The Station").  The NET/ROM node gets `netrom.id`, the alias in
`services.node` and, as the station's further addresses, the address of
each service that has an `address netrom` line, that of each `netrom`
interface of [`lsockemud`](#lsockemud-stationd) and those of
[`reserve`](#reserve-stationd).  The static routes named here replace
any that packetd had.  If the configuration names some of these blocks
but not `netrom`, the station has no NET/ROM node and stationd answers
no NET/ROM calls.

The protocols this file names are those of packetd's file or fewer.
packetd always does AX.25; it does NET/ROM if its own file has a
`netrom` block, ROSE if it has a `rose` block and FlexNet if it has a
`flexnet` block, which may be written `flexnet {}`.  A station may leave out
a protocol that packetd does, and a station with none of these blocks is
an AX.25 station.  A station may not name one that packetd does not do:
packetd then refuses the identity whole, and stationd ends with
packetd's reason, as it does for a file it cannot read, and exits with
status 1.

```
Error: packetd will not take the station's identity: this node does no ROSE
```

The same holds for anything else in the identity that packetd refuses,
such as a neighbor on a port packetd does not have, and it holds when
packetd restarts and is given the identity again.  `--check` reads this
file alone and does not catch it.

If it names none of them, packetd's identity is left to `packetctl`.
The operator then lists the address of each service that has an `address
netrom` line, and of each `netrom` and `rose` interface of `lsockemud`,
in the `reserve` block of packetctl's file.  stationd keeps trying to
bind an address until packetd has it.

## `rose` (stationd)

The ROSE node, in the same grammar as `packetctl.kdl`:

```kdl
rose {
    ax25 "KZ2X-10"
    address "3100617401"
    route "2080" via="F6BVP-11" port="f6bvp"
    node "2080175526" "F6BVP-10"
    node "2080175520" "F6BVP-8"
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `rose.ax25` | station ID | required in the block | The AX.25 address of the node's links. |
| `rose.address` | X.121 address, repeats | required in the block | The node's ten-digit addresses: `address "3100555123"`.  ROSE has no port numbers: the callsign called at an address chooses the service.  At each of these addresses the node answers a call to `station.id` or to `rose.ax25`, and each service answers a call to a station ID it has an `address ax25` line for, unless that line limits it with `ports=`. |
| `rose.route` | prefix, `via=`, `port=`, `mask=`, repeats | none | A static ROSE route: `route "3100" via="VK2DOT" port="vhf" mask=4`, the prefix 1 to 10 digits, the mask 0 to 10 significant digits and by default the prefix's length. |
| `rose.node` | X.121 address, station ID, repeats | none | A ROSE node that a caller can reach, given by its ten-digit address and its AX.25 address: `node "2080175526" "F6BVP-10"`.  ROSE nodes do not announce their addresses, so the station knows only those listed here.  packetd holds the list and gives it to its clients: the node's `RNODES` prints it, and `RC F6BVP-10` calls F6BVP-10 at the address given here.  A line routes nothing, so the address needs a `rose.route` too.  Each station ID may appear only once, and two may name one address. |
| `rose.route.options` | refused | none | A route has no options.  The options of a call depend on the far end's address, and are set in `rose.prefix`. |
| `rose.prefix` | prefix, `mask=`, `options`, repeats | none | A prefix block sets the options for calls whose far end has an X.121 address beginning with the prefix: `prefix "2080" { options { message_per_packet } }`.  The prefix is 1 to 10 digits.  The mask, 0 to 10, is the number of digits that must match, by default all that are written.  Each prefix may appear only once.  A call gets the options of the longest prefix that matches its far end's address, whatever route it takes, and also those of its neighbor (packet-api.md, "Identity"). |
| `rose.prefix.options` | option names, one to a line | required in the block | The options for those calls, each a workaround for an erratum of the ROSE implementation at the far end.  The names are `long_data_packets`, `message_per_packet`, `nointerrupts`, `resend_after_reset` and `confirms_collisions`, which a neighbor may also have; a neighbor's other options are refused here (linux-ax25-errata.md, "Options"). |

## `flexnet` (stationd)

The station's FlexNet node: its address, the range of SSIDs that begins
there, and the neighbors it exchanges routes with.  Without this block
the station has no FlexNet node.  packetd's own file has to have a
`flexnet` block too.

```kdl
flexnet {
    id "N7LEM-3"
    highest_ssid 9
    neighbor "DB0FHN" port="vhf"
    neighbor "N7LEM-2" port="udp0" passive=#true
    neighbor "VK2DOT" port="vhf" relaxed=#true
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `flexnet.id` | station ID | required in the block | The node's address, which its links to the neighbors come from.  It may be `netrom.id`, `rose.ax25` or the address of a service.  A call that goes by FlexNet from an address outside the node's range passes through this address. |
| `flexnet.highest_ssid` | integer 0 to 15 | the SSID of `flexnet.id` | The highest SSID the node answers for; the lowest is that of `flexnet.id`, and this may not be below it.  The FlexNet network sends the station every call for an address in the range. |
| `flexnet.neighbor` | station ID, `port=`, `passive=`, `relaxed=`, repeats | none | A FlexNet node on the port.  packetd places the link to it and places it again after it fails, or with `passive=#true` only answers it.  With `relaxed=#true` packetd is relaxed about the rules of the routing link for this neighbor, which is meant for one that runs (X)Net; leave it out for any other.  Each neighbor may appear only once, and none may be an address in the node's own range. |

## `arngll` (stationd)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `arngll.address` | HAM-64 address | required in the block | The station's ARNGLL address. |

## `reserve` (stationd)

The addresses the station holds for other programs, in the same grammar
as `packetctl.kdl`:

```kdl
netrom {
    id "KZ2X-3"
}
rose {
    ax25 "KZ2X"
    address "3100617001"
}
reserve {
    address netrom "KZ2X-6"
    address rose "3100617002"
}
```

packetd takes a NET/ROM or ROSE call for this station only if it is to
one of the station's addresses, and lets a program bind no other.  The
addresses of the node, of the station's own services and of lsockemud's
interfaces are in the blocks that describe them.  `reserve` is for a
program that this file has no block for: any other client of packetd that
has an address of its own.
Each line makes one address the station's and says nothing else about
it.  packetd takes no route to the address from a neighbor, a program may
bind it, and a call to it while no program has it bound is refused.
stationd's own services do not answer there.

A reserved address needs the `netrom` or `rose` block of its protocol,
because packetd runs neither protocol without a node.  stationd refuses
a configuration that reserves an address the node, a service or an
interface of lsockemud's already has, and names both, because two
programs cannot answer at one address.  Neither NET/ROM nor ROSE routes
to an AX.25 address, and the `flexnet` block gives the range that FlexNet
routes to, so an AX.25 address needs no reservation, and `address ax25`
is refused here.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `reserve.address` | `netrom "CALL-N"` or `rose "DIGITS"`, repeats | none | An address held for another program: a station ID for NET/ROM, or a ten-digit X.121 address for ROSE. |

## `lsockemud` (stationd)

lsockemud provides Linux's AX.25, NET/ROM and ROSE sockets to programs
written for the kernel's implementation
([linux-sockets](../lsockemud/design/linux-sockets.md)).  stationd starts
it if this stanza is present, and the stanza is its whole configuration:

```kdl
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
}
netrom {
    id "KZ2X-3"
}
rose {
    ax25 "KZ2X"
    address "3100617001"
}
lsockemud {
    interface "ax0" {
        ax25 {
            port "vhf"
            id "KZ2X-1"
        }
    }
    interface "nr0" {
        netrom {
            id "KZ2X-5"
            alias "KZLNX"
        }
    }
    interface "rose0" {
        rose {
            address "3100617002"
        }
    }
    user 1000 "KZ2X"
}
```

Each `interface` stands for a network interface that the kernel would
have had, and gives the addresses of one protocol.  stationd adds the
address of each `netrom` and `rose` interface to the addresses it gives
packetd, so it is written only here.  Such an interface needs the
`netrom` or `rose` block of its protocol, and stationd refuses a
configuration in which its address is also the node's, a service's or a
`reserve` line's, and names both.

stationd starts lsockemud once packetd has the station's identity and
serves its clients, and tells it where packetd's sockets are, so the
stanza needs the `tnc` section and says nothing of them.  The program is
a daemon, found beside stationd's own.  `stationd --check` prints the service
socket, the interfaces, the users and the neighbors, and says when
lsockemud refuses routing updates.  It does not ask the kernel for its
interfaces.  lsockemud does when it starts, and does not run if the
kernel has one with the name of one of its own.

A program such as `axparms`, `nrparms` or `rsparms`, run by the superuser
or by the user lsockemud runs as, changes the station's routes and
neighbors in packetd through lsockemud.  If `allow_routing_updates` is
`#false`, lsockemud refuses every such change, whoever asks for it, and
never connects to packetd's control socket.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `lsockemud.socket` | path | `/run/lsockemud/lsockemud.sock` | The Unix-domain socket where lsockemud answers librax25. |
| `lsockemud.allow_routing_updates` | bool | `#true` | Whether programs may change the station's routes and neighbors.  With `#false` the ioctls `SIOCADDRT`, `SIOCDELRT` and `SIOCRSCLRRT` fail with `EPERM` for every caller, the superuser included. |
| `lsockemud.interface` | blocks | none | `interface "NAME" { … }`, one for each interface, with one of the three blocks below.  The name is 1 to 15 characters, as the kernel's are. |
| `lsockemud.interface.ax25` | block | none | An interface on one of packetd's ports. |
| `lsockemud.interface.ax25.port` | port name | required in the block | The port. |
| `lsockemud.interface.ax25.id` | station ID | required in the block | The interface's AX.25 address. |
| `lsockemud.interface.netrom` | block | none | An interface to NET/ROM. |
| `lsockemud.interface.netrom.id` | station ID | required in the block | The NET/ROM address that programs may bind there. |
| `lsockemud.interface.netrom.alias` | NET/ROM alias | none | The alias advertised for the address while a program listens at it. |
| `lsockemud.interface.rose` | block | none | An interface to ROSE. |
| `lsockemud.interface.rose.address` | X.121 address | required in the block | The interface's ten-digit address. |
| `lsockemud.user` | user id and station ID, repeats | none | `user 1000 "KZ2X"`: the address that a user's sockets are bound with, as `axparms --assoc` set it. |
| `lsockemud.neighbor` | station ID, `options`, repeats | none | `neighbor "KZ2Y-5" { options { drop_first_datagram_octet } }`: a far station and the errata of the kernel's that lsockemud reproduces for it. |
| `lsockemud.neighbor.options` | block | none | The options, one name to a line.  The one option is `drop_first_datagram_octet` ([errata](../design/linux-ax25-errata.md), A1). |

## `port` (stationd)

`port "vhf" { … }`, one block for each port that the station configures.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `port.address` | station ID | the NET/ROM node's address, else the ROSE node's `ax25` | The port's address. |
| `port.digipeat` | station IDs | none | The addresses the port repeats for: `digipeat "N7LEM-7" "RELAY"`. |
| `port.neighbor` | neighbor, `via=`, `mode=`, `max_calls=`, repeats | none | How a neighbor on the port is reached: `neighbor "VK2DOT" via="RELAY,W1XX" mode="G3RUH9600 IL2PC"`, the digipeaters on the way and the modulation and framing its links use.  A neighbor that is named by a NET/ROM or ROSE route but has no such line is reached directly, in the port's default mode.  `max_calls=254` sets the highest channel, 1 to 4095, for ROSE calls to and from the neighbor: packetd places none above it, and answers one the neighbor places there with a DIAGNOSTIC packet.  Without it any channel up to 4095 is used.  The limit is the range of channels agreed for the link, as X.25 has it, and it binds both ends.  A RATS ROSE switch accepts channels only up to 254.  For a Linux neighbor it must be at least that system's `rose_maximum_vcs`, which is 50 unless it has been changed. |
| `port.neighbor.options` | option names, one to a line | none | The neighbor's options, all but the last a workaround for an erratum of the neighbor's: `neighbor "VK2DOT" { options { long_info_fields } }`.  The names are `long_info_fields`, `segment_unnegotiated`, `long_data_packets`, `message_per_packet`, `nointerrupts`, `resend_after_reset`, `confirms_collisions`, `nodiagnostics`, `dce_when_restarts_cross` and `calls_survive_link_reset` (linux-ax25-errata.md, "Options"; packet-api.md, "Neighbors"). |

## `tls` (stationd)

The station's certificate.  A binding presents it if the binding has a
`tls` block that names no certificate of its own.  A binding without a
`tls` block is unencrypted, whatever this section says.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `tls.cert_path` | path | none | The certificate. |
| `tls.key_path` | path | none | Its private key. |
| `tls.auto_cert` | bool | `#false` | Generate a self-signed certificate instead, each time stationd starts.  It is kept with its key in the directory that `station.sockets` names. |

## `ttylink` (stationd)

Where stationd answers a person calling to talk to the operator, and
where the operator connects to take the calls (session-manager.md 4.8).
The operator logs in over SSH as `operator.callsign`, with the password
or key that `userd` keeps, and opens one session channel for each
call they will take, up to `operator.slots`.  A call gets a free channel
if there is one.  If every channel has a call, the caller is sent
`operator.busy`, and if the operator is not connected, `operator.away`.
In both cases stationd then disconnects the caller.  A NET/ROM alias
leads callers to the block's first `ax25` address, so a block with a
`netrom` address must have an `ax25` one too.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `ttylink.address` | `ax25 "CALL-N"` (with `ports="vhf,uhf"`), `netrom "ALIAS" quality=N` or `tcp "host" port` | at least one | Where callers reach the operator; repeats. |
| `ttylink.operator` | block | required | Where the operator connects. |
| `ttylink.operator.address` | `tcp "host" port` | required in the block | The SSH port the operator connects to. |
| `ttylink.operator.callsign` | station callsign | required in the block | Who may log in to take calls. |
| `ttylink.operator.slots` | integer, 1 or more | required in the block | How many calls the operator takes at once, one SSH channel each. |
| `ttylink.operator.busy` | string | `"The operator is busy.  Leave mail for <callsign> at <bbs>."` | What a caller is told when every slot has a call. |
| `ttylink.operator.away` | string | `"The operator is away.  Leave mail for <callsign> at <bbs>."` | What a caller is told when the operator is not connected. |

## `telemetry` (both)

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `telemetry.otlp_endpoint` | string | none | An OpenTelemetry collector to export to. |
| `telemetry.service_name` | string | the binary's name (`stationd` or `ubbnode`) | The service name reported to the collector. |
| `telemetry.log_filter` | string | `"info"` | The log filter, in `tracing` directive syntax. |

## `userd` (stationd)

stationd starts `userd`, the service that knows the station's users and
who is connected, and gives it this block together with
`station.password_hash`.  `userd` keeps two databases, `identity.db` for
passwords, TOTP secrets, keys and roles, and `profiles_node.db` for the
profiles, the White Pages and the number that the next sessions are
numbered from.  The block may be left out.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `userd.storage` | path | `station.storage` | The directory `userd` keeps its databases in; `":memory:"` keeps nothing. |

## `messagesd` (stationd)

stationd starts `messagesd`, the service that keeps the station's
messages and its forwarding history, and gives it this block together
with the station's address.  When the station has a BBS, `messagesd` is
also given what `services.bbs` says about messages: the partners, the
filters, the lifetimes and the White Pages.  Only `messagesd` opens the
two databases, `messages.db` and `hadr.db`.  The block may be left out.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `messagesd.storage` | path | `station.storage` | The directory `messagesd` keeps its databases in; `":memory:"` keeps nothing. |

## `programs` (stationd)

The other programs of the station that stationd starts, keeps running
and stops ([supervision](design/supervision.md)).  Each line gives a
program and then its arguments:

```kdl
tnc {
    control unix "/run/packetd-control/control.sock"
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
}
programs {
    modem "timberwolf" "/etc/urf/timberwolf.kdl"
    ipmodemd "ipmodemd" "/etc/urf/ipmodemd.kdl"
    packetd "packetd" "/etc/urf/packetd.kdl"
    aprsd "aprsd" "/etc/urf/aprsd.kdl"
}
```

These programs are daemons.  If the path of one is relative, stationd
looks for it beside its own program, and an absolute path names a program
that is installed elsewhere.  The arguments are passed as they are
written.  They name the program's own configuration file, which stationd
does not read.  A relative path among them is relative to the directory
stationd was started in.

stationd does not start a program that has no line here.  If the station
needs one, something else has to run it, and `tnc` still says where
packetd is.  lsockemud has no line because the
[`lsockemud`](#lsockemud-stationd) stanza has stationd start it, after
the programs of the table.  stationd starts the programs in the order of
the table, whatever their order in the file, with its own services after
packetd and before aprsd.  A station that starts packetd, or any of the
programs below it in the table, must have a `tnc` section, because
stationd has to configure packetd before the others can use it.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `programs.modem` | program and arguments, repeats | none | A software modem, such as timberwolf. |
| `programs.ipmodemd` | program and arguments, repeats | none | ipmodemd, an IP modem: it carries AX.25 frames over UDP and TCP as timberwolf carries them over the air.  Its one argument is its configuration file, which gives its sockets, its channels and the stations on each.  One ipmodemd has as many of each as the station needs. |
| `programs.packetd` | program and arguments | none | packetd.  The sockets that `tnc` names must be those that packetd's own configuration names. |
| `programs.aprsd` | program and arguments | none | The APRS daemon.  `services.aprs.address` says where the node finds it. |
| `programs.ipgated` | program and arguments | none | The gateway that carries IP over the packet protocols. |
| `programs.kissemud` | program and arguments | none | The TNC emulator. |

[The design of ipmodemd's file](../packetd/design/ipmodemd-config.md)
describes what the file holds, and `ipmodemd --check FILE` prints what
ipmodemd understood of one.  A channel in it is what a port in packetd's
configuration names, and each `route` of the channel says where one
station is: at a host and port number over UDP, or at the other end of a
TCP connection.  The channel's `broadcast` line names the destinations,
such as NODES, that every station on it should hear.

ipmodemd sends a frame to the next station that has to handle it.  If a
route is named for that station, the frame goes where the route says.
Otherwise it goes where the station was last heard, if that was in the
last hour.  A UI frame for a destination on the channel's `broadcast` line
goes to every address of the channel.  Any other frame is not sent, and
packetd logs the station that ipmodemd has no address for, so a station
that is to be called before it has been heard needs a `route`.  A NET/ROM
port needs `broadcast "NODES"` on its channel, or no neighbor hears the
node's routes.  packetd needs one port for the channel, not one for each
station.

ipmodemd looks up the DNS name of a UDP route when it starts and every
five minutes after that, so a station with dynamic DNS is found again
after its address changes.  It takes the first address of the name that
is of a family the route's socket has.  A name that has not resolved yet
does not keep ipmodemd from starting or affect the other routes: nothing
is sent there until a lookup succeeds.  If a later lookup fails, ipmodemd
goes on using the address it has.  Either failure is logged once, and so
is the recovery.  The name of a station that ipmodemd connects to over TCP
is looked up each time it connects.

A datagram belongs to the route that has the address and port it came
from.  If none has both, it belongs to the route that has the address,
provided that all the routes with that address have one port, so a
station behind NAT is heard whatever port its router sends from.
Stations at one address with different ports are told apart only by their
ports.  If routes of several channels have the address and port, the frame
belongs to the channel whose route there names the station that sent it,
or the last digipeater that repeated it, most specifically: by its
address, then by its callsign, then with `"*"`.  A frame that none of them
names is dropped.  Two channels may not have routes with one name at one
address and port.  Frames for the station always go to the port number in
the route.  A datagram that belongs to no route is dropped, unless a route
on the socket has the host `"*"`.  Such a route takes datagrams from
anyone, and ipmodemd then sends to the address they came from until it has
been silent for an hour.  Anyone who can reach the socket is on that
channel.

## `services` (both)

Each child is a service, and the service runs because its block is
present.  A service block written at the top level of the file is
refused, with a note that it belongs under `services`.

| Key | Type | Meaning |
| --- | --- | --- |
| `services.node` | block | The node's command interface: where it answers besides the station ID. |
| `services.telnet` | block | Telnet bindings; the listener keys below.  stationd starts the program `telnet`, a helper in the directory `station.libexec` names, for each connection. |
| `services.ssh` | block | SSH bindings.  stationd starts the program `ssh`, a helper in the directory `station.libexec` names, for each connection, and `ssh` starts the helper `sftp` for a client that asks for files. |
| `services.http` | block | The web interface. |
| `services.finger` | block | A finger listener; the listener keys.  stationd starts the program `finger`, a helper in the directory `station.libexec` names, for each connection. |
| `services.finger.address` | `tcp "host" port`, repeats | As `services.telnet.address`.  Every service that only listens takes it. |
| `services.chat` | block | The chat conference, which `chatd` runs. |
| `services.convers` | block | The CONVERS conference, which `chatd` runs. |
| `services.aprs` | block | The APRS daemon, aprsd, that the node's APRS pages and commands read. |
| `services.bbs` | block | The BBS: its settings, where it answers, and its listeners. |
| `services.relay` | block | The FBB relay port.  stationd starts the program `relay`, a helper in the directory `station.libexec` names, for each connection. |
| `services.spawn` | blocks | `spawn "NAME" { … }`, an external command offered as a service. |
| `services.gateway` | blocks | `gateway "NAME" { … }`, an address that places a call for whoever reaches it, as LinBPQ's CMDALIAS. |

### `services.node`

The node answers at the station ID whatever this says, and the block
adds more addresses.  A `netrom` line gives the node its alias:

```kdl
netrom {
    id "KZ2X-10"
}
services {
    node {
        address ax25 "KZ2X-2"
        address netrom "KZNODE"
    }
}
```

The alias stands for `netrom.id` and not for the node's `ax25` address,
so other nodes list this one as `KZNODE:KZ2X-10`.  It is the alias in
the header of the NODES broadcasts, and the prompt and INFO show it.  It
takes no `quality`, because each neighbor works out for itself what a
route to the node is worth.  The node has at most one, and a station
that has one needs the `netrom` block.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.node.address` | an address kind, repeats | none | Where the node also answers, and its NET/ROM alias; the address kinds below, with at most one `netrom` line and no `quality` on it. |

### The listener keys, `services.telnet`

Every listening service takes `address`.  Only telnet takes `transmit`.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.telnet.address` | `tcp "host" port`, repeats | none | Bind this address; `"*"` is every interface.  Every address given is listened on. |
| `services.telnet.address.tls` | block | none | Serve TLS on this binding.  If empty, `tls {}`, it presents the station's certificate, and the file must have a `tls` section.  With `cert` and `key`, it presents its own.  Without it the binding is plain. |
| `services.telnet.address.tls.cert` | path | none | The binding's own certificate; given with `key`. |
| `services.telnet.address.tls.key` | path | none | Its private key; given with `cert`. |
| `services.telnet.transmit` | `"anyone"`, `"local"` or `"proved"` | `"local"` | Who may connect out over the air from a session here without having proved the callsign they logged in as: anyone who reaches the listener, only a caller who reached a loopback listener, or nobody.  A caller who gave a password or an SRP-6a proof always may.  So may a station that arrived over the air, because it is transmitting already. |

### `services.ssh`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.ssh.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |
| `services.ssh.host_key` | path | `ssh_host_key` under `station.storage` | The host key that clients are shown, here and at the ttylink operator port; generated when the file does not exist. |

### `services.http`

stationd starts `webd`, the web server, if this block is present, and
passes it each connection to these addresses
([webd](../webd/design/webd.md)).

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.http.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`. |

### `services.chat`

stationd starts `chatd`, the service that has the conferences, if this
block or `services.convers` is present.  It gives `chatd` both blocks,
the station's address and the node's alias.  `chatd` publishes what is
said at `conferences.sock`, a socket in the directory that
`station.sockets` names.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.chat.address` | an address kind, repeats | none | Where chat answers; the address kinds. |
| `services.chat.welcome` | string | `""` | The text shown on joining. |
| `services.chat.link` | blocks | none | A link to another chat node. |
| `services.chat.link.remote` | station ID | required | The node to link to. |
| `services.chat.link.alias` | NET/ROM alias | none | Its alias. |

### `services.convers`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.convers.address` | an address kind, repeats | none | Where the conference answers; empty means by command from the node alone. |
| `services.convers.host` | string | the station's callsign | This host's name, as CONVERS spells it on the wire: one word of at most ten characters.  Any other value is refused. |
| `services.convers.channel` | string and number, repeats | none | `channel "wx" 3`, a name the conference accepts for a channel. |
| `services.convers.link` | station IDs, repeats | none | Another conference host to keep a link to. |

### The address kinds, `services.node.address`

Where a service answers callers.  Each line is one address, and lines
may repeat.

| Form | Meaning |
| --- | --- |
| `address ax25 "N7LEM-1"` | Answer AX.25 calls to this station ID, and ROSE calls to it at the station's X.121 addresses if the station has a `rose` block. |
| `address ax25 "N7LEM-1" ports="vhf0,udp0"` | Answer AX.25 calls to this station ID on those ports only, named as packetd names them.  A call on another port is not answered at all, and neither is a ROSE call, which arrives on no port of the service's choosing.  LinBPQ's PERMITTEDAPPLS does the same. |
| `address netrom "LEMBBS" quality=200` | Answer NET/ROM calls to this alias, advertised at this quality (1–255).  In `services.node`, the line is the alias of the NET/ROM node itself and has no `quality`. |
| `address tcp "host" port` | Answer telnet here, through the program `telnet`; a `tls` block as under `services.telnet.address`.  The caller logs in and is then connected to this service.  A caller who proved no callsign may connect out over the air only if this is a loopback address, as with `transmit "local"`.  Not ABTP's.  A spawn service answering here is a spawn port. |

### `services.bbs`

The BBS: its settings, its forwarding partners, where it answers, and
its listeners.  The BBS runs if this block is present.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.operator` | station ID | none | Where the BBS's `O` command reaches a person: the address at which the talk service answers. |
| `services.bbs.whitepages` | block | none | If present, the station takes part in the White Pages: it sends the broadcast to the addresses the block gives, and takes the updates other BBSs send to `WP`.  An empty block takes the updates and sends no broadcast.  The station keeps, looks up and shows the White Pages with or without the block. |
| `services.bbs.whitepages.broadcast_to` | `"TO@BBS"`, repeats | none | Where the White Pages broadcast goes: a bulletin titled `WP Update` to each address at every housekeeping run, saying what changed in the last five days. |
| `services.bbs.srp` | bool | `#false` | Offer SRP authentication to callers. |
| `services.bbs.personal_lifetime_days` | integer | `30` | How long a personal message is kept. |
| `services.bbs.bulletin_lifetime_days` | integer | `30` | How long a bulletin is kept. |
| `services.bbs.traffic_lifetime_days` | integer | `30` | How long an NTS message is kept. |
| `services.bbs.bid_lifetime_days` | integer | `60` | How long a BID is remembered. |
| `services.bbs.max_age_days` | integer | `30` | The oldest a message may be when it is received or submitted, by the date on its first R: line, or by the BID lifetime if that is shorter; an older one is held. |
| `services.bbs.maint` | block | none | If present, the station expires messages past their lifetime, purges what it killed, and forgets old BIDs.  If absent, it does none of that. |
| `services.bbs.maint.interval` | duration | `"24h"` | How often maintenance runs.  Zero is refused: to run none, leave the `maint` block out. |
| `services.bbs.maint.interval.secs` | integer | `0` | The block spelling of a duration: seconds. |
| `services.bbs.maint.interval.nanos` | integer | `0` | The block spelling of a duration: nanoseconds. |
| `services.bbs.beacon` | block | none | Send the FBB mail beacons on UI frames; below. |
| `services.bbs.beacon.every` | duration | required | How often.  Zero is refused: to send none, leave the `beacon` block out. |
| `services.bbs.beacon.port` | strings | every port | The ports to send on, by the names packetd gives them. |
| `services.bbs.beacon.headers` | bool | `#true` | Send the header beacon, addressed to `FBB`: one line per bulletin that was stored, or released from hold, since the last beacon, ended by a line naming the last message's serial number and `!!`.  stationd does not keep what it announced across a restart, so the first beacon after it starts has the newest bulletins the station holds, as many as go in four frames on each port, and a restart repeats what was announced before.  A beacon longer than the port's `paclen` is sent in several frames, divided at the ends of lines.  A bulletin whose frame was sent on no port is in the next beacon.  A line that is longer than the `paclen` by itself is left out, and a warning in the log gives the bulletin's serial.  A BBS user reads the message whose serial is 1234 with `R #1234`.  Nothing is sent while there is no bulletin to announce. |
| `services.bbs.beacon.mail_for` | bool | `#true` | Send the mail-for beacon, addressed to `MAIL`: `Mail for:` and the callsigns with unread personal mail here, in as many frames as the port's `paclen` needs, each beginning with `Mail for:`.  Nothing is sent while nobody has any. |
| `services.bbs.lifetime_from` | list of blocks | none | Lifetime overrides by sender. |
| `services.bbs.lifetime_from.call` | string | `""` | The sender. |
| `services.bbs.lifetime_from.days` | integer | `0` | The lifetime. |
| `services.bbs.lifetime_to` | list of blocks | none | Lifetime overrides by recipient; the keys of `services.bbs.lifetime_from`. |
| `services.bbs.lifetime_at` | list of blocks | none | Lifetime overrides by AT address; the keys of `services.bbs.lifetime_from`. |
| `services.bbs.address hierarchical` | string | none | This station's own hierarchical address, such as `GB7XXX.GBR.EU`: the area a bulletin has reached when its address holds ours, and the address in the R: line of every message forwarded from here.  It is written `address hierarchical "GB7XXX.GBR.EU"`, at most once.  It is a mail address and not one the BBS answers at.  One the routing tables cannot read is refused. |
| `services.bbs.four_char_continents` | bool | `#false` | Match continents by four characters. |
| `services.bbs.forward_personal_to_many` | bool | `#false` | Send a personal message to every matching route. |
| `services.bbs.sys_messages_to_sysop` | bool | `#false` | Address the station's own notices to its sysop, such as a message the filters held, to the operator of `station.id` rather than to SYSOP, as LinBPQ's SendSYStoSYSOPCall does. |
| `services.bbs.forward_remote` | blocks | none | A forwarding partner; below. |
| `services.bbs.filters` | block | none | Message filters; below. |
| `services.bbs.autofwd` | block | none | Automatic route selection; below. |
| `services.bbs.address` | an address kind, repeats | none | Where the BBS answers; the address kinds.  The kind `hierarchical` is above. |
| `services.bbs.smtp` | block | none | An SMTP listener; the listener keys.  stationd starts the program `smtp`, a helper in the directory `station.libexec` names, for each connection. |
| `services.bbs.pop3` | block | none | A POP3 listener; the listener keys.  stationd starts the program `pop3`, a helper in the directory `station.libexec` names, for each connection. |
| `services.bbs.nntp` | block | none | An NNTP listener; the listener keys.  stationd starts the program `nntp`, a helper in the directory `station.libexec` names, for each connection. |
| `services.bbs.imap` | block | none | An IMAP listener; the listener keys.  stationd starts the program `imap`, a helper in the directory `station.libexec` names, for each connection. |
| `services.bbs.ftp` | block | none | An FTP listener.  stationd starts the program `ftp`, a helper in the directory `station.libexec` names, for each connection. |
| `services.bbs.ftp.address` | `tcp "host" port`, repeats | none | As `services.telnet.address`.  With a `tls` block the client connects in the clear and asks for TLS with `AUTH TLS` (explicit FTPS).  Until it has, no user name or password is taken.  A file or listing is sent only over TLS, by a data connection that resumes the control connection's TLS session.  Implicit FTPS (`ftps://`, port 990) is not served. |
| `services.bbs.ftp.passive_ports` | two integers | `49152 65535` | The lowest and the highest port for passive data connections, each from 1 to 65535, shared by all FTP clients.  A range whose first port is above its last is refused.  Each transfer in progress takes one port, so the range limits how many can run at once. |
| `services.bbs.charset` | string | `"iso-8859-1"` | The character set of mail from the air that is neither ASCII nor UTF-8, by the name that mail programs know it by, such as `"koi8-r"` or `"ibm850"`.  The Internet's servers and the gateway to the Internet provider label such text with it, and the web pages show the text as it decodes it.  The web terminal offers it beside UTF-8.  It changes nothing in what is stored or forwarded.  A name that is not 1 to 40 letters, digits, `-`, `_`, `+` and dots is refused; one that no mail program knows is not. |
| `services.bbs.abtp` | block | none | Answer ABTP forwarding partners. |
| `services.bbs.abtp.address` | `ax25` or `netrom` address, repeats | none | Where ABTP answers; the address kinds, but not `tcp`.  Telnet asks a caller to log in, which the program of an ABTP partner cannot do, so a `tcp` address here is refused. |

### `services.bbs.forward_remote`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.forward_remote.id` | station ID | required | The partner BBS, and the ID to call it at.  As in LinBPQ, it is recognized when it calls from any SSID of its callsign, and a message @ its callsign is for it.  A caller from the Internet is taken for the partner only after proving the callsign. |
| `services.bbs.forward_remote.enabled` | bool | `#true` | `#false` keeps the block: nothing is routed to the partner and the timer does not call it; the partner may still call and is answered. |
| `services.bbs.forward_remote.to_calls` | list of strings | none | Route messages to these callsigns here. |
| `services.bbs.forward_remote.at_calls` | list of strings | none | Route messages at these BBSs here. |
| `services.bbs.forward_remote.ha_patterns` | list of strings | none | Route bulletins whose hierarchical address matches here. |
| `services.bbs.forward_remote.ha_patterns_personal` | list of strings | none | The same for personal messages. |
| `services.bbs.forward_remote.fwd_interval` | duration | `"1h"` | How often the timer calls; `0` never calls on the timer. |
| `services.bbs.forward_remote.rev_fwd_interval` | duration | `0` | The least time between reverse calls, from the last call that reached the partner; `0` is every `fwd_interval`. |
| `services.bbs.forward_remote.reverse_flag` | bool | `#false` | Call the partner for its mail even with nothing to send. |
| `services.bbs.forward_remote.max_fbb_block_size` | integer | `10000` | The largest FBB block. |
| `services.bbs.forward_remote.mbl` | block, `ctrl_z=#true` | absent | Forward to this partner MBL style.  A message goes as plain ASCII at its prompt, with no proposals and no compression, ended by `/EX` or, with `ctrl_z=#true`, by Ctrl-Z.  Its SID then offers neither `F` nor `B`.  A partner that sets `allow_b1`, `allow_b2` or `allow_didadit` cannot also be MBL. |
| `services.bbs.forward_remote.allow_b1` | bool | `#false` | Offer FBB B1. |
| `services.bbs.forward_remote.allow_b2` | bool | `#false` | Offer FBB B2. |
| `services.bbs.forward_remote.allow_didadit` | bool | `#false` | Offer DIDADIT.  Two stations that both offer it use it even when both also offer B2, and it carries the body of a message without its subject or its files.  A message that comes by it has its BID as its subject.  A partner forwarded MBL style is never offered it. |
| `services.bbs.forward_remote.personal_only` | bool | `#false` | Forward personal messages only. |
| `services.bbs.forward_remote.send_new` | bool | `#false` | Call as soon as a message is queued. |
| `services.bbs.forward_remote.con_timeout` | duration | `"2m"` | How long the partner has to answer our SID when it calls us, and how long a connect script may run, retries included; a caller no block names has 120 seconds. |
| `services.bbs.forward_remote.address` | `hierarchical "W1AW.CT.USA.NA"` | none | Where the partner is, written `address hierarchical "W1AW.CT.USA.NA"`, at most once.  One the routing tables cannot read is refused. |
| `services.bbs.forward_remote.fwd_times` | list of strings | none | Bands of the day, `HHMM-HHMM` in UTC, when the timer may call; a band may pass midnight. |
| `services.bbs.forward_remote.connect_script` | list of strings | none | The connect script, one line per string: `TIMES`, `C`, `ELSE DELAY`, `PAUSE`, `MSGTYPE`, `SKIPCON`, `SKIPPROMPT`, `TEXTFORWARDING`, `INTERLOCK`, `IDLETIME`, `NEEDLF` as LinBPQ spells them, and anything else sent as typed (forward-session.md). |
| `services.bbs.forward_remote.ax25` | `port=` and `via=` | NET/ROM | Call on this AX.25 port, named as packetd names it, through `via="A,B"`; `port=` is required.  Absent, the partner is reached by NET/ROM. |
| `services.bbs.forward_remote.abtp` | `password=` and `id=` | FBB | Forward by ABTP: the shared password, and the station ID to dial when it is not `id`. |

### `services.bbs.filters`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.filters.rej_from` | list of strings | none | Reject messages from these. |
| `services.bbs.filters.rej_to` | list of strings | none | Reject messages to these. |
| `services.bbs.filters.rej_at` | list of strings | none | Reject messages at these. |
| `services.bbs.filters.rej_bid` | list of strings | none | Reject these BIDs. |
| `services.bbs.filters.hold_from` | list of strings | none | Hold messages from these. |
| `services.bbs.filters.hold_to` | list of strings | none | Hold messages to these. |
| `services.bbs.filters.hold_at` | list of strings | none | Hold messages at these. |
| `services.bbs.filters.hold_bid` | list of strings | none | Hold these BIDs. |
| `services.bbs.filters.bad_words` | list of strings | none | Hold messages containing these. |
| `services.bbs.filters.filter_wp_bulls` | bool | `#false` | Drop white-pages bulletins. |
| `services.bbs.filters.dont_check_from_call` | bool | `#false` | Do not check the sender's callsign. |
| `services.bbs.filters.refuse_bulls` | bool | `#false` | Refuse every bulletin. |
| `services.bbs.filters.fbb_filter` | blocks | none | An FBB-style filter. |
| `services.bbs.filters.fbb_filter.action` | `A`, `R` or `H` | `"A"` | Accept, reject or hold a match. |
| `services.bbs.filters.fbb_filter.msg_type` | `P`, `B`, `T` or `*` | `"*"` | The message type it applies to. |
| `services.bbs.filters.fbb_filter.from` | string | `""` | The sender pattern. |
| `services.bbs.filters.fbb_filter.at` | string | `""` | The AT pattern. |
| `services.bbs.filters.fbb_filter.to` | string | `""` | The recipient pattern. |
| `services.bbs.filters.fbb_filter.bid` | string | `""` | The BID pattern. |
| `services.bbs.filters.fbb_filter.min_len` | integer | `0` | The rule applies to messages at least this long; `0` is any length. |

### `services.bbs.autofwd`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.bbs.autofwd.enabled` | bool | `#false` | Choose among equally good partners from observed forwarding. |
| `services.bbs.autofwd.reselect_interval` | duration | `"1h"` | How long a choice stands before it is made again. |

### `services.aprs`

APRS itself (the digipeater, the IGate, the beacon and the station
database) belongs to aprsd, which is configured in its own file.
ubbnode reads the database for its `APRS` command, and `webd` reads it
for the web pages.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.aprs.address` | `unix "/path"` or `url "http://host:port"` | required | Where aprsd serves them: its `serve.address`. |
| `services.aprs.icon_file` | path | none | The symbol icon sheet the web map uses. |

### `services.relay`

The FBB relay port.  A caller gives a callsign and a password, and the
port accepts the mail that the caller forwards.  The password is the one
the caller has at the station, and a caller who gives a wrong one, has
none, or whose account is disabled is refused.  A password of the form
`password$port$call` is a PAT gateway login, as it is in LinBPQ.  In
that case the station calls `call` from the caller's callsign, over
AX.25 on the port named by `port`, or by NET/ROM if that is `0`.  It
reports `Connected to call`, or why the call failed, and joins the
caller to the call until either end hangs up.  In a gateway login the
part before the first `$` is the caller's password, and the station
places no call until it has checked it
([users](../userd/design/users.md), "Who may transmit").  A station with no
`services.bbs` takes no mail on the port: it answers the caller's SID with
`FQ` and disconnects.  PAT gateway logins work there as anywhere.

The block takes the listener keys and no others: each `address` is as
`services.finger.address`.

### `services.beacons`

Periodic UI frames.  Each beacon is one `beacon` node, whose argument is
the text to send.  In the example, `KZ2X-1/N` addressed to `ID` is the
Kantronics node advertisement, and the line addressed to `BEACON` is an
informational beacon.

```kdl

services {
    beacons {
        beacon from="KZ2X-1" to="ID" every="30m" port="2m" "KZ2X-1/N"
        beacon to="BEACON" via="BROCK" every="1h" port="2m" "KZ2X, Cambridge MA"
    }
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.beacons.beacon` | text, and properties | none, repeats | One beacon, its text the node's own argument.  `to=` is the destination it is addressed to, such as `ID` or `BEACON`, and `every=` is how often; both are required.  `from=` is the station ID it is transmitted as, `station.id` when absent.  `via=` names digipeaters, comma separated.  `port=` names the ports to send on, comma separated, by the names packetd gives them, and is every port when absent.  `name=` is what the logs call it. |

### `services.heard`

The list of stations heard, which `MHEARD` shows.  A station is listed
once for each port and each way it was heard, so one that both sends
frames and connects takes two lines.  The list is trimmed periodically
in the background, not each time a station is heard.  `MHEARD` never
shows more than `keep` stations, and the rest are deleted on the next
pass.

```kdl

services {
    heard { keep 500; every "5m" }
}
```

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.heard` | block | `keep 500`, `every "5m"` | The heard list's size and how often it is trimmed.  Absent, the defaults apply: the list is always bounded. |
| `services.heard.keep` | integer | `500` | The most stations to remember, and the most `MHEARD` shows.  Zero is refused. |
| `services.heard.every` | duration | `"5m"` | How often the stations past `keep` are deleted. |


### `services.spawn`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.spawn.command` | program and arguments | required | `command "/usr/local/bin/wx" "--raw"`.  A program named without a directory is looked for in `PATH`. |
| `services.spawn.attach` | `"tty"`, `"socket"` or `"pty"` | required | How the program is attached to the session.  `socket` is a socket pair with no discipline.  A line that a telnet caller ends with CR LF or CR NUL ends there with CR alone, as a line from the air does.  `pty` is a fresh pseudo-terminal, and `signals=#false` clears `ISIG`; it echoes what an Internet caller types and not what a caller over the air types.  `tty` is for a program that controls a line discipline itself.  From the Internet it is a socket pair under stationd's discipline, which the program controls through `Tty` on its station socket.  Over the air the program is handed the call, a connection to packetd on standard input, so an ordinary program with an `ax25` or `netrom` address must say `pty` or `socket` (session-manager.md 4.1.1).  There is no default: a block without `attach` is refused. |
| `services.spawn.address` | an address kind, repeats | none | Where the command answers; the address kinds. |

### `services.gateway`

A gateway places a call for whoever reaches its address, and joins the
caller to it.  The call is placed as the node's `CONNECT` places one:
from the caller's callsign with its SSID flipped, or from another free
SSID of that callsign when the flipped one is taken, however the caller
reached the station.  When the call ends, the caller is at the node.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `services.gateway.call` | `ax25 "call" port="name" [via="digi,…"]` or `netrom "node"` | required | The call placed: an AX.25 link on the port named, through the digipeaters named, or a NET/ROM circuit. |
| `services.gateway.address` | an address kind, repeats | none | Where the gateway answers; the address kinds. |

## `isp` (both)

stationd runs the gateway to an Internet mail provider if this block is
present, and only stationd uses its keys.  ubbnode uses only whether the
block is present: without it, `SEND` at the BBS refuses a message to an
email address ([email-address](../mail/design/email-address.md)).

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `isp.smtp_host` | string | none | The SMTP server; without it no mail goes out. |
| `isp.smtp_port` | integer | `25` | Its port. |
| `isp.smtp_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 465, else `"starttls"` | How the SMTP connection is secured. |
| `isp.pop3_host` | string | none | The POP3 server; without it no mail is fetched. |
| `isp.pop3_port` | integer | `110` | Its port. |
| `isp.pop3_tls` | `"none"`, `"starttls"` or `"tls"` | `"tls"` on port 995, else `"starttls"` | How the POP3 connection is secured. |
| `isp.account_name` | string | none | The account; required with `pop3_host`, and with `auth_needed`. |
| `isp.account_pass` | string | `""` | Its password. |
| `isp.auth_needed` | bool | `#false` | Authenticate to SMTP as `account_name`. |
| `isp.gmail_mode` | bool | `#false` | Fetched mail names its addressee after a `+`, as Gmail allows: when `account_name` is `station@gmail.com` or `station`, mail for `station+n7lem@gmail.com` is stored for N7LEM.  Mail with no such address of the account goes to SYSOP. |
| `isp.ehlo_name` | string | `"ubb"` | The name sent in EHLO. |
| `isp.my_domain` | string | `"ubb.local"` | The station's mail domain.  Mail from VK2DOT goes out as from `vk2dot` at this domain, and fetched mail for `vk2dot` at this domain is stored for VK2DOT.  Fetched mail for `bull/wx` is a bulletin to WX and for `nts/w1aw` is traffic to W1AW, and both are held until the sysop releases them.  Fetched mail that names nobody at this domain goes to SYSOP.  With `gmail_mode`, fetched mail is not matched against this domain. |
| `isp.poll_interval` | duration | `"5m"` | How often to poll, no oftener than `"30s"`. |
| `isp.remote_email` | string | none | A domain whose mail the ISP carries.  With `"ampr.org"`, a message to `VK2DOT @ AMPR.ORG` is sent to `vk2dot@ampr.org`.  Mail to an email address goes out whether or not this is set. |
