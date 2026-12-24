# Addresses the station holds for other programs

**Status: approved by the owner on 24 December 2026; not yet built.**
When it is built, its text moves into `control-socket.md` ("The station's
addresses"), `docs/stationd/config.md`, `docs/packetd/packetctl.md` and
`docs/lsockemud/design/linux-sockets.md`, and this file goes.

## The problem

packetd decides two things from the station's identity alone: whether a
NET/ROM or ROSE call is for this station or is to be relayed, and
whether a route a neighbor offers leads back here.  So the identity has
to name every address that is the station's, whether or not a program is
listening there at the moment.  If it did not, an address would stop
being the station's whenever its program restarted, and packetd would
take a neighbor's route to it and relay its calls away.

stationd already adds the addresses of its own services to the identity,
from their `address netrom` lines.  For a program stationd knows nothing
about, the operator writes an `own_address` line in the `netrom` block.
That line has three faults.  Its name says nothing about what it is for.
It sits in the block that describes the node, though it describes some
other program.  And for lsockemud, the one program that needs it today,
the same address is written a second time in lsockemud's own file, and
lsockemud refuses to start when the two disagree.

## Mechanism and policy

packetd has the mechanism and none of the policy.  Its identity holds a
list of the station's addresses, and it treats every address on the list
alike: it does not know which program an address is for, and binding an
address never puts it on the list.

Which addresses go on the list is decided by whoever configures the
node.  A station run by stationd is configured by stationd, which works
the list out from the stanzas of `station.kdl`.  A node that runs
packetd without stationd is configured by its operator, who has to
reserve each address a program will use, in `packetctl.kdl`.  Nothing
does it for them.

## The decision

The `own_address` line goes.  Two things replace it.

### `lsockemud` is a stanza of the station's configuration

A station that runs lsockemud has stationd start it, and describes it in
`station.kdl`, as it describes its other services:

```kdl
lsockemud {
    socket "/run/urf/lsockemud/lsockemud.sock"
    interface "ax0" {
        ax25 {
            port "vhf0"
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
            address "3100617001"
        }
    }
    user 1000 "KZ2X"
}
```

The stanza is lsockemud's whole configuration, in the grammar its own
file has now, without the `daemon` block: stationd knows where packetd
is from `tnc`.  stationd starts lsockemud because the stanza is there,
and gives it the stanza and packetd's sockets, as it does for the
services it starts.  The `programs.lsockemud` line goes, and so does
lsockemud's own configuration file: lsockemud is a program that stationd
starts, and is not run without it.

Before it configures packetd, stationd adds the address of each
`netrom` interface and each `rose` interface to the identity it sends.
Each address is therefore written once, and lsockemud is started only
after packetd has it.

### `reserve` holds an address for a program the configuration does not describe

The identity part of a configuration (`station.kdl` and `packetctl.kdl`
share it) gains a `reserve` stanza:

```kdl
reserve {
    address netrom "KZ2X-6"
    address rose "3100617002"
}
```

Each line makes one address the station's and says nothing else about
it.  packetd answers for a reserved address as for any of the station's:
a program may bind it, no route to it is taken from a neighbor, and a
call to it while nothing is bound is refused.

`reserve` is for a program the configuration has no stanza for: any
client of the packet API with an address of its own, whether the station
is run by stationd or is packetd alone, given its identity by
`packetctl`.

AX.25 has no line here.  An AX.25 address is not routed, so nothing has
to be known about it before a program binds it.

A ROSE address may also be written as an `address` line of the `rose`
block, which lists the X.121 addresses the node answers for.  The two
places add to the same list.  `reserve` is the one to use for an address
that belongs to another program, so that the `rose` block describes the
node alone.

## The names

The node's own address is `id` everywhere, and the station's further
addresses are `addresses` everywhere.  An address is a callsign with an
SSID, and is never called a callsign.

| | Configuration | API (`Node`) | Code |
|---|---|---|---|
| The node's own address | `netrom { id }` | `id` | `id` |
| The node's alias | `netrom { alias }` | `alias` | `alias` |
| The station's further NET/ROM addresses | not written as a list: they are the services' `address netrom` lines, lsockemud's `netrom` interfaces and the `address netrom` lines of `reserve` | `addresses` | `addresses` |

The `netrom` block is then `id`, `alias` and `route`.

## What stationd sends packetd

The NET/ROM part of the identity has the node's `id` and `alias`, and as
its `addresses` the union of three sources: every service's
`address netrom` line, every `netrom` interface of the `lsockemud`
stanza, and every `address netrom` line of `reserve`.  The ROSE part has
the `rose` block's addresses, the `rose` interfaces of the `lsockemud`
stanza and the `address rose` lines of `reserve`.  An address named in
two of the sources is refused when the configuration is read, with both
places named, because two programs cannot both answer at it.

`packetctl` sends the same from `packetctl.kdl`, where the only sources
are the `netrom` and `rose` blocks and `reserve`.

## Settled by the owner, 24 December 2026

The `lsockemud` stanza is lsockemud's whole configuration, as written
above.  A `reserve` line has `address` first, the order a service block
uses.  The live tests of lsockemud and librax25 start lsockemud as
stationd does, with its stanza and packetd's sockets, and none is
removed or weakened.  The alias of a `netrom` interface is advertised
while a program listens there, as now.
